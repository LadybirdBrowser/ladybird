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
//! C++ keeps the object behind the wrapper and the storage that the wrapper is remembered in:
//! - The wrapper of a wrappable in the main world is in Bindings::Wrappable::m_main_world_wrapper, a weak slot at a
//!   fixed offset of the object, which Rust reads in place (dom_bindings::wrappable_main_world_wrapper()). The slot is
//!   weak: the wrapper keeps the wrappable alive, and nothing but a preservation keeps the wrapper alive.
//! - The wrapper of a wrappable in a world other than the main one is in a weak map of the Bindings::WrapperWorld, a C++
//!   cell that the realm's host defined data keeps alive.
//! - The generated C++ bindings create the wrapper of a C++ object (Bindings::Wrappable::create_wrapper()), as only
//!   they know the host class and the unforgeable attributes of each interface implemented in C++. The wrappers of a
//!   C++ object that an object of an interface implemented in Rust owns are the owner's, which Rust creates itself.
//!
//! Nothing here holds a wrapper beyond a call: a wrapper lives in locals, which the collector scans, until the slot or
//! the map of its world remembers it. The main-world fast path reads the slot without a call into C++.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Object, Realm, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::interface::realm_argument;
use crate::bindings::realm_data::{WrapperWorld, wrapper_world_if_set_up, wrapper_world_of};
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

    /// The wrapper of the wrappable that the Bindings::WrapperWorld, which is no main world, remembers in the realm, or
    /// null.
    fn web_bindings_wrapper_world_wrapper_for(
        world: *mut c_void,
        wrappable: *mut c_void,
        realm: *mut c_void,
    ) -> *mut c_void;

    /// Remembers the wrapper of the wrappable in the Bindings::WrapperWorld of the wrapper's realm.
    fn web_bindings_wrapper_world_set_wrapper(world: *mut c_void, wrappable: *mut c_void, wrapper: *mut c_void);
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
        // SAFETY: The world is no main world, and the wrappable and the realm are live.
        let wrapper = unsafe {
            web_bindings_wrapper_world_wrapper_for(
                wrapper_world.as_ptr(),
                wrappable.as_ptr(),
                wrapper_realm.as_ptr().cast(),
            )
        };
        if let Some(wrapper) = NonNull::new(wrapper.cast::<Object>()) {
            // SAFETY: LibWeb returns a live wrapper.
            return unsafe { Gc::from_non_null(wrapper) };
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
    unsafe {
        web_bindings_wrapper_world_set_wrapper(wrapper_world.as_ptr(), wrappable.as_ptr(), wrapper.as_ptr().cast());
    }
    wrapper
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
