/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The wrappers of the objects that LibWeb implements in C++, the Bindings::Wrappable objects: finding the wrapper of a
//! wrappable in a wrapper world, and creating it there.
//!
//! Rust owns the algorithm of wrapping. A wrapper is a JS object, so the steps that look a wrapper up, choose the realm
//! a new wrapper is created in, create it, give a custom element's wrapper the prototype of its definition, and
//! remember it in its world run here, for the Rust bindings and, through web_bindings_wrap(), for the C++ callers that
//! still need a wrapper.
//!
//! Rust also owns the storage that a wrapper is remembered in:
//! - The wrapper of a wrappable in the main world is in Bindings::Wrappable::m_main_world_wrapper, a weak reference at a
//!   fixed offset of the object, which C++ only constructs and destroys, and which Rust reads and writes in place
//!   (dom_bindings::wrappable_main_world_wrapper()). The slot is weak: the wrapper keeps the wrappable alive, and nothing
//!   but a preservation keeps the wrapper alive.
//! - The wrapper of a wrappable, or of an object of an interface implemented in Rust, in a world other than the main
//!   one is in the WorldWrappers of the data of the world's realm, as a world other than the main one has one realm.
//!   Both sides of each entry are weak.
//!
//! C++ keeps the object behind the wrapper, and the generated C++ bindings create the wrapper of a C++ object
//! (Bindings::Wrappable::create_wrapper()), as only they know the host class and the unforgeable attributes of each
//! interface implemented in C++. The wrappers of a C++ object that an object of an interface implemented in Rust owns are
//! the owner's, which Rust creates itself.
//!
//! Nothing here holds a wrapper strongly beyond a call: a wrapper lives in locals, which the collector scans, until the
//! slot or the map of its world remembers it. The main-world fast path reads the slot without a call into C++.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::hash::{Hash, Hasher};
use core::ptr::NonNull;
use std::collections::HashMap;

use libjs_rust::api::{CellHeader, Gc, GcWeak, JSObject, Object, Realm, Vm, object_from_abi, wrappable_of};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::interface::realm_argument;
use crate::bindings::realm_data::{RealmData, WrapperWorld, realm_data, wrapper_world_if_set_up, wrapper_world_of};
use crate::bindings::services::web_bindings_relevant_global_object_of_node_document;

unsafe extern "C" {
    /// The Bindings::Wrappable that the wrappable's relevant global object wraps, if the wrappable knows it.
    fn web_bindings_wrappable_relevant_global_impl(wrappable: *mut c_void) -> *mut c_void;

    /// A new wrapper of the wrappable in the realm, as Bindings::Wrappable::create_wrapper() creates it.
    fn web_bindings_create_wrapper(realm: *mut c_void, wrappable: *mut c_void) -> *mut c_void;

    /// The cell of the object of an interface implemented in Rust that owns the wrappable, with the
    /// Web::Bindings::InterfaceName of the interface, or null if none owns it.
    fn web_bindings_wrappable_rust_interface_owner(wrappable: *mut c_void, interface_name: *mut u16) -> *mut c_void;

    /// The wrapper of an object of an interface implemented in Rust in the wrapper world of the realm, which the
    /// generated Rust bindings define.
    fn web_rust_bindings_wrap(realm: *mut c_void, interface_name: u16, cell: *mut c_void) -> *mut c_void;

    /// Gives the new wrapper of the element the prototype of the element's custom element definition, if it is a custom
    /// element whose definition has one in the wrapper's realm.
    fn web_bindings_set_prototype_from_custom_element_definition_if_needed(element: *mut c_void, wrapper: *mut c_void);

}

/// The wrapper of the Bindings::Wrappable whose cell starts at `wrappable` in the wrapper world of `realm`, which the
/// first call for that world creates. Only a wrappable without a wrapper in the main world, or a call in another
/// world, takes a call into C++.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable, and `realm` a live realm of LibWeb.
#[inline(always)]
pub(crate) unsafe fn wrap_wrappable_in_realm(vm: &Vm, realm: Gc<Realm>, wrappable: NonNull<c_void>) -> Gc<Object> {
    // SAFETY: Guaranteed by the caller.
    if let Some(wrapper) = unsafe { dom_bindings::wrappable_main_world_wrapper(wrappable) } {
        // SAFETY: The weak reference holds a live wrapper.
        let wrapper = unsafe { Gc::<Object>::from_non_null(wrapper.cast()) };
        // NB: A wrapper in the main world is in a realm of the main world, so a call in the wrapper's own realm needs
        //     no look at the world of the call's realm.
        if wrapper.shape().realm() == realm || wrapper_world_of(vm, realm).is_main_world() {
            return wrapper;
        }
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { find_or_create_wrapper(vm, realm, wrappable) }
}

/// The wrapper of the wrappable in the wrapper world of the realm, for the C++ callers that need it. C++ looks for a
/// wrapper in the main world first, so this only runs to find a wrapper in another world, or to create one.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, and `wrappable` the start of the cell of a live Bindings::Wrappable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_wrap(realm: *mut c_void, wrappable: NonNull<c_void>) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let (vm, realm) = unsafe { realm_argument(realm) };
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe { find_or_create_wrapper(vm, realm, wrappable) };
    wrapper.as_ptr().cast()
}

#[inline(never)]
unsafe fn find_or_create_wrapper(vm: &Vm, preferred_realm: Gc<Realm>, wrappable: NonNull<c_void>) -> Gc<Object> {
    let wrapper_world = wrapper_world_of(vm, preferred_realm);
    if wrapper_world.is_main_world() {
        // SAFETY: Guaranteed by the caller.
        if let Some(wrapper) = unsafe { dom_bindings::wrappable_main_world_wrapper(wrappable) } {
            // SAFETY: The weak reference holds a live wrapper.
            return unsafe { Gc::from_non_null(wrapper.cast()) };
        }
    }

    // SAFETY: Guaranteed by the caller.
    let wrapper_realm = unsafe { wrapper_realm_for_wrappable(vm, wrapper_world, preferred_realm, wrappable) };
    if !wrapper_world.is_main_world() {
        // SAFETY: Guaranteed by the caller.
        let cell = unsafe { cell_header(wrappable) };
        if let Some(wrapper) = realm_data(vm, wrapper_realm).world_wrappers.wrapper_for(cell) {
            return wrapper;
        }
    }

    // SAFETY: The realm and the wrappable are live.
    let wrapper = unsafe { create_wrapper(wrapper_realm, wrappable) };

    // SAFETY: Guaranteed by the caller.
    if unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) }.is_a(NodeClassId::Element) {
        // SAFETY: The wrappable is a live element, and the wrapper its new wrapper.
        unsafe {
            web_bindings_set_prototype_from_custom_element_definition_if_needed(
                wrappable.as_ptr(),
                wrapper.as_ptr().cast(),
            );
        }
    }

    // SAFETY: The wrapper is a live wrapper of the wrappable in a realm of the world.
    unsafe { remember_wrapper(vm, wrapper_world, wrappable, wrapper) };
    wrapper
}

/// Makes the world remember `wrapper`, a wrapper in a realm of the world, as the wrapper of the wrappable.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable, and `wrapper` a live wrapper of it in a
/// realm of `wrapper_world`.
unsafe fn remember_wrapper(vm: &Vm, wrapper_world: WrapperWorld, wrappable: NonNull<c_void>, wrapper: Gc<Object>) {
    if !wrapper_world.is_main_world() {
        // SAFETY: Guaranteed by the caller.
        let cell = unsafe { cell_header(wrappable) };
        realm_data(vm, wrapper.shape().realm())
            .world_wrappers
            .set_wrapper(vm, cell, wrapper);
        return;
    }
    // SAFETY: Guaranteed by the caller.
    if let Some(existing) = unsafe { dom_bindings::wrappable_main_world_wrapper(wrappable) } {
        assert!(
            existing == wrapper.as_non_null().cast(),
            "a wrappable has one wrapper in the main world"
        );
        return;
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { dom_bindings::set_wrappable_main_world_wrapper(wrappable, Some(wrapper.as_non_null().cast())) };
}

/// The cell that starts at `cell`.
///
/// # Safety
///
/// `cell` must be the start of a live cell.
#[inline(always)]
unsafe fn cell_header(cell: NonNull<c_void>) -> Gc<CellHeader> {
    // SAFETY: Guaranteed by the caller.
    unsafe { Gc::from_non_null(cell.cast()) }
}

/// Makes the world of the realm remember the global object of the realm, which wraps the realm's global, as the
/// wrapper of that global, once LibWeb set the host defined data of the realm up.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, whose global object is a wrapper.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_remember_global_object_wrapper(realm: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    let (vm, realm) = unsafe { realm_argument(realm) };
    let global_object = realm.global_object();
    let global = wrappable_of(&global_object).expect("the global object of a realm of LibWeb wraps a global");
    // SAFETY: The global object is a live wrapper of the global in the realm.
    unsafe { remember_wrapper(vm, wrapper_world_of(vm, realm), global, global_object) };
}

/// The finalize hook of every wrapper host class: the world of the wrapper's realm forgets the wrapper.
///
/// # Safety
///
/// The runtime calls the hook with a wrapper of the class that is being finalized.
pub(crate) unsafe extern "C" fn finalize_platform_object(wrapper: *mut JSObject) {
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe { object_from_abi(wrapper) };
    let Some(wrappable) = wrappable_of(&wrapper) else {
        return;
    };
    // NB: A wrapper outside the main world is never in the slot of the main world.
    // SAFETY: A wrapper keeps its wrappable alive until both are swept.
    if unsafe { dom_bindings::wrappable_main_world_wrapper(wrappable) } == Some(wrapper.as_non_null().cast()) {
        // SAFETY: As above.
        unsafe { dom_bindings::set_wrappable_main_world_wrapper(wrappable, None) };
        return;
    }
    // NB: A finalizer must not allocate, so only a realm whose data exists can have remembered the wrapper.
    if let Some(data) = wrapper.shape().realm().embedder_data::<RealmData>() {
        // SAFETY: As above.
        let cell = unsafe { cell_header(wrappable) };
        data.world_wrappers.forget_wrapper(cell, wrapper);
    }
}

/// The wrappers that a wrapper world other than the main one remembers, which the data of the world's only realm holds:
/// the wrapper of each object of the world that has one there, by the identity hash of the object's cell, which stays
/// the same wherever the collector moves the cell. Both sides of an entry are weak, so that the map keeps neither the
/// object nor the wrapper alive; the entries of dead cells stay until the map prunes them.
#[derive(Default)]
pub(crate) struct WorldWrappers {
    entries: RefCell<HashMap<u32, Vec<WorldWrapper>>>,
    entry_count: Cell<usize>,
    entry_count_to_prune_at: Cell<usize>,
}

struct WorldWrapper {
    cell: GcWeak<CellHeader>,
    wrapper: GcWeak<Object>,
}

impl WorldWrapper {
    fn is_live(&self) -> bool {
        self.cell.get().is_some() && self.wrapper.get().is_some()
    }
}

/// The identity hash of the cell.
fn identity_hash(cell: Gc<CellHeader>) -> u32 {
    /// A Hasher that keeps the identity hash that Gc::hash() writes.
    struct IdentityHash(u32);
    impl Hasher for IdentityHash {
        fn finish(&self) -> u64 {
            u64::from(self.0)
        }
        fn write(&mut self, _: &[u8]) {
            unreachable!("a cell hashes as its identity hash");
        }
        fn write_u32(&mut self, hash: u32) {
            self.0 = hash;
        }
    }
    let mut hasher = IdentityHash(0);
    cell.hash(&mut hasher);
    hasher.0
}

impl WorldWrappers {
    const MINIMUM_ENTRY_COUNT_TO_PRUNE_AT: usize = 64;

    /// The wrapper that the world remembers for the cell, if it is alive.
    pub(crate) fn wrapper_for(&self, cell: Gc<CellHeader>) -> Option<Gc<Object>> {
        let entries = self.entries.borrow();
        let bucket = entries.get(&identity_hash(cell))?;
        bucket
            .iter()
            .find(|entry| entry.cell.get() == Some(cell))
            .and_then(|entry| entry.wrapper.get())
    }

    /// Makes the world remember `wrapper` as the wrapper of the cell, which must have no other live wrapper here.
    pub(crate) fn set_wrapper(&self, vm: &Vm, cell: Gc<CellHeader>, wrapper: Gc<Object>) {
        if self.entry_count.get() >= self.entry_count_to_prune_at.get() {
            self.prune();
        }
        let hash = identity_hash(cell);
        let new_cell = GcWeak::new(vm.heap(), cell);
        let new_wrapper = GcWeak::new(vm.heap(), wrapper);
        let mut entries = self.entries.borrow_mut();
        let bucket = entries.entry(hash).or_default();
        if let Some(entry) = bucket.iter_mut().find(|entry| entry.cell.get() == Some(cell)) {
            if let Some(existing) = entry.wrapper.get() {
                assert!(existing == wrapper, "an object has one wrapper in a wrapper world");
                return;
            }
            entry.wrapper = new_wrapper;
            return;
        }
        bucket.push(WorldWrapper {
            cell: new_cell,
            wrapper: new_wrapper,
        });
        self.entry_count.set(self.entry_count.get() + 1);
    }

    /// Makes the world forget `wrapper`, if it remembers it as the wrapper of the cell. This allocates nothing, so a
    /// finalizer may call it.
    pub(crate) fn forget_wrapper(&self, cell: Gc<CellHeader>, wrapper: Gc<Object>) {
        let hash = identity_hash(cell);
        let mut entries = self.entries.borrow_mut();
        let Some(bucket) = entries.get_mut(&hash) else {
            return;
        };
        // NB: The weak reference to a dying wrapper may already be cleared when its finalizer runs. An entry of the
        //     cell without a live wrapper is the one to forget then, and a wrapper that replaced it is kept.
        let Some(index) = bucket
            .iter()
            .position(|entry| entry.cell.get() == Some(cell) && entry.wrapper.get().is_none_or(|live| live == wrapper))
        else {
            return;
        };
        bucket.swap_remove(index);
        if bucket.is_empty() {
            entries.remove(&hash);
        }
        self.entry_count.set(self.entry_count.get() - 1);
    }

    /// Drops the entries whose cell or wrapper died, and lets the map grow to twice what is left before the next prune.
    fn prune(&self) {
        let mut entries = self.entries.borrow_mut();
        entries.retain(|_, bucket| {
            bucket.retain(WorldWrapper::is_live);
            !bucket.is_empty()
        });
        let entry_count = entries.values().map(Vec::len).sum::<usize>();
        self.entry_count.set(entry_count);
        self.entry_count_to_prune_at
            .set((entry_count * 2).max(Self::MINIMUM_ENTRY_COUNT_TO_PRUNE_AT));
    }
}

/// A new wrapper of the wrappable in the realm, or the wrapper in the realm's world of the object of an interface
/// implemented in Rust that owns it.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb, and `wrappable` the start of the cell of a live Bindings::Wrappable.
unsafe fn create_wrapper(realm: Gc<Realm>, wrappable: NonNull<c_void>) -> Gc<Object> {
    let mut interface_name = 0;
    // SAFETY: Guaranteed by the caller.
    let owner = unsafe { web_bindings_wrappable_rust_interface_owner(wrappable.as_ptr(), &raw mut interface_name) };
    let wrapper = if owner.is_null() {
        // SAFETY: Guaranteed by the caller.
        unsafe { web_bindings_create_wrapper(realm.as_ptr().cast(), wrappable.as_ptr()) }
    } else {
        // SAFETY: The realm is live, and LibWeb returns the live cell of an object of the interface.
        unsafe { web_rust_bindings_wrap(realm.as_ptr().cast(), interface_name, owner) }
    };
    let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("a wrapper of the wrappable is created");
    // SAFETY: The wrapper is live, and the caller's local keeps it alive until its world remembers it.
    unsafe { Gc::from_non_null(wrapper) }
}

/// The realm that a new wrapper of the wrappable in the world is created in: in the main world, the relevant realm of
/// the wrappable where that is in the world, so that the wrapper is the same whichever realm of the world asks for it
/// first; in any other world, the preferred realm, as a world other than the main one has one realm.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
unsafe fn wrapper_realm_for_wrappable(
    vm: &Vm,
    wrapper_world: WrapperWorld,
    preferred_realm: Gc<Realm>,
    wrappable: NonNull<c_void>,
) -> Gc<Realm> {
    if !wrapper_world.is_main_world() {
        return preferred_realm;
    }

    // SAFETY: Guaranteed by the caller.
    if unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) }.is_a(NodeClassId::Node) {
        // NB: The relevant realm of a node is the realm of the relevant settings object of its node document, whose
        //     global object is the relevant global object of the node document.
        // SAFETY: The wrappable is a live node.
        let global = unsafe { web_bindings_relevant_global_object_of_node_document(wrappable.as_ptr()) };
        let global = NonNull::new(global.cast::<Object>()).expect("a node document has a relevant global object");
        // SAFETY: LibWeb returns a live global object.
        let relevant_realm = unsafe { Gc::<Object>::from_non_null(global) }.shape().realm();
        if let Some(relevant_world) = wrapper_world_if_set_up(vm, relevant_realm) {
            assert!(
                !relevant_world.is_main_world() || relevant_world == wrapper_world,
                "a node has a relevant realm in the main world of another agent"
            );
            if relevant_world == wrapper_world {
                return relevant_realm;
            }
        }
        return preferred_realm;
    }

    // SAFETY: Guaranteed by the caller.
    let relevant_global_impl = unsafe { web_bindings_wrappable_relevant_global_impl(wrappable.as_ptr()) };
    if let Some(relevant_global_impl) = NonNull::new(relevant_global_impl)
        // SAFETY: LibWeb returns a live Bindings::Wrappable.
        && let Some(wrapper) = unsafe { dom_bindings::wrappable_main_world_wrapper(relevant_global_impl) }
    {
        // SAFETY: The weak reference holds a live wrapper.
        let relevant_global_realm = unsafe { Gc::<Object>::from_non_null(wrapper.cast()) }.shape().realm();
        if wrapper_world_if_set_up(vm, relevant_global_realm) == Some(wrapper_world) {
            return relevant_global_realm;
        }
    }

    preferred_realm
}
