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
//! remember it in its world run here.
//!
//! Rust also owns the storage that a wrapper is remembered in:
//! - The wrapper of a wrappable in the main world is in Bindings::Wrappable::m_main_world_wrapper, a weak reference at a
//!   fixed offset of the object, which C++ only constructs and destroys, and which Rust reads and writes in place
//!   (dom_bindings::wrappable_main_world_wrapper()). The slot is weak: the wrapper keeps the wrappable alive, and nothing
//!   but a preservation keeps the wrapper alive.
//! - The wrapper of a wrappable, or of an object of an interface implemented in Rust, in a world other than the main
//!   one is in the WorldWrappers of the data of the world, which every realm of the world shares. Both sides of each
//!   entry are weak.
//!
//! C++ keeps the object behind the wrapper, and tells the interface of a C++ object, which the wrapper is created for
//! with the host class that the generated bindings give for the interface (see create_wrapper()). The interface of a
//! node is in the table by node class that the generated WrapperFactory.cpp defines, without a call into C++. The
//! wrappers of a C++ object that an object of an interface implemented in Rust owns are the owner's.
//!
//! Nothing here holds a wrapper strongly beyond a call: a wrapper lives in locals, which the collector scans, until the
//! slot or the map of its world remembers it. The main-world fast path reads the slot without a call into C++.
//!
//! A wrapper that script gave state of its own is preserved: it lives as long as its wrappable does, so that the state
//! does too. In the main world, a flag of the wrappable says so, and its visit_edges() visits the wrapper in the slot.
//! In any other world, the WorldWrappers of the world keep the wrapper as an ephemeron of the wrappable.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::hash::{Hash, Hasher};
use core::ptr::NonNull;
use std::collections::HashMap;

use libjs_rust::api::{
    CellHeader, Gc, GcWeak, JS_HOST_CLASS_IS_PLATFORM_OBJECT, JS_HOST_CLASS_OBJECT, JSHostClass, JSObject, Object,
    PropertyKey, Realm, ThrowCompletionOr, Trace, Visitor, Vm, host_class_of, host_data_of, is_host_instance_of,
    object_from_abi, wrappable_of,
};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::bindings::OnMainThreadByContract;
use libweb_rust::dom::node_class::{NODE_CLASS_ID_COUNT, NodeClassId};

use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::custom_element_prototype::custom_element_definition_prototype;
use crate::bindings::intrinsics::{
    create_wrapper_of_cpp_interface, create_wrapper_of_cpp_interface_with_shape_kept_in_realm,
};
use crate::bindings::realm_data::{WrapperWorld, world_data, wrapper_world_if_set_up, wrapper_world_of};
use crate::bindings::services::web_bindings_relevant_settings_object_of_node_document;
use crate::bindings::world_realms::{is_window, realm_of_world_for_window, window_of_realm};
use crate::html::environments::agent_data;
use crate::html::environments::realm_execution_context_of_raw_settings_object;

/// The class that the wrapper class of every interface implemented in Rust derives from.
#[allow(non_upper_case_globals, reason = "the class keeps the name that C++ gave it")]
pub(crate) static web_bindings_rust_interface_wrapper_host_class: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_OBJECT,
    "RustInterface",
    None,
    core::ptr::null(),
    JS_HOST_CLASS_IS_PLATFORM_OBJECT,
);

/// The wrapper of an object of an interface implemented in Rust that C++ code names, see the generated bindings.
#[cfg(web_idl_bindings)]
pub(crate) use crate::bindings::generated::wrap_rust_interface_object;

/// Without the generated bindings, C++ code names no interface that is implemented in Rust.
#[cfg(not(web_idl_bindings))]
pub(crate) unsafe fn wrap_rust_interface_object(_: *mut c_void, _: u16, _: *mut c_void) -> *mut c_void {
    unreachable!("without the generated bindings, C++ code names no interface that is implemented in Rust")
}

unsafe extern "C" {
    /// The Bindings::Wrappable that the wrappable's relevant global object wraps, if the wrappable knows it.
    fn web_bindings_wrappable_relevant_global_impl(wrappable: *mut c_void) -> *mut c_void;

    /// The Web::Bindings::InterfaceName of the interface of the Bindings::Wrappable.
    fn web_bindings_wrappable_interface_name(wrappable: *mut c_void) -> u16;

    /// The cell of the object of an interface implemented in Rust that owns the wrappable, with the
    /// Web::Bindings::InterfaceName of the interface, or null if none owns it.
    fn web_bindings_wrappable_rust_interface_owner(wrappable: *mut c_void, interface_name: *mut u16) -> *mut c_void;
}

#[allow(non_upper_case_globals, reason = "the tables are named as in C++")]
unsafe extern "C" {
    /// The Web::Bindings::InterfaceName of the wrappers of the nodes of each class, by class id, for a class whose
    /// wrappers are created with nothing beyond the shape that their realm keeps for the wrappers of the interface,
    /// once it keeps one, or 0 for any other class. The generated WrapperFactory.cpp defines the table.
    safe static web_bindings_node_wrapper_interface_names: [u16; NODE_CLASS_ID_COUNT];

    /// The Web::Bindings::InterfaceName of the nodes of each class, by class id, or 0 for a class whose nodes do not
    /// implement an interface of their own. The generated WrapperFactory.cpp defines the table.
    safe static web_bindings_node_interface_names: [u16; NODE_CLASS_ID_COUNT];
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
    // SAFETY: Guaranteed by the caller, and the weak reference holds a live wrapper.
    let main_world_wrapper = unsafe {
        dom_bindings::wrappable_main_world_wrapper(wrappable).map(|wrapper| Gc::<Object>::from_non_null(wrapper.cast()))
    };
    if let Some(wrapper) = main_world_wrapper {
        // NB: A wrapper in the main world is in a realm of the main world, so a call in the wrapper's own realm needs
        //     no look at the world of the call's realm.
        if wrapper.shape().realm() == realm || wrapper_world_of(vm, realm).is_main_world() {
            return wrapper;
        }
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { find_or_create_wrapper(vm, realm, wrappable, main_world_wrapper) }
}

/// Whether the wrappable has a wrapper in the wrapper world of the realm, without creating one.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
pub(crate) unsafe fn has_wrapper_in_realm(vm: &Vm, realm: Gc<Realm>, wrappable: NonNull<c_void>) -> bool {
    if wrapper_world_of(vm, realm).is_main_world() {
        // SAFETY: Guaranteed by the caller.
        return unsafe { dom_bindings::wrappable_main_world_wrapper(wrappable) }.is_some();
    }
    // SAFETY: Guaranteed by the caller.
    let cell = unsafe { cell_header(wrappable) };
    world_data(vm, realm).wrappers.wrapper_for(cell).is_some()
}

/// Preserves the wrapper of the node in the main world, which this creates in the node's relevant realm if there is
/// none, for C++.
///
/// # Safety
///
/// `node` must be the start of the cell of a live DOM::Node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_preserve_main_world_wrapper_of_node(node: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    if unsafe { dom_bindings::wrappable_main_world_wrapper_is_preserved(node) } {
        return;
    }
    // SAFETY: Guaranteed by the caller.
    let settings_object = unsafe { web_bindings_relevant_settings_object_of_node_document(node.as_ptr()) };
    // SAFETY: LibWeb returns a live settings object.
    let realm = unsafe { realm_execution_context_of_raw_settings_object(settings_object).as_ref() }
        .realm()
        .expect("a settings object has a realm");
    // SAFETY: The node is live.
    let vm = unsafe { vm_of_cell(node.as_ptr()) };
    // SAFETY: The realm and the node are live.
    let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, node) };
    preserve_wrapper(vm, wrapper);
}

/// The wrapper of the wrappable in the wrapper world of `preferred_realm`, which this creates if the world has none,
/// given `main_world_wrapper`, the wrapper of the wrappable in the main world, if it has one.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable, `preferred_realm` a live realm of LibWeb,
/// and `main_world_wrapper` what the main world slot of the wrappable holds.
#[inline(never)]
unsafe fn find_or_create_wrapper(
    vm: &Vm,
    preferred_realm: Gc<Realm>,
    wrappable: NonNull<c_void>,
    main_world_wrapper: Option<Gc<Object>>,
) -> Gc<Object> {
    let wrapper_world = wrapper_world_of(vm, preferred_realm);
    if wrapper_world.is_main_world()
        && let Some(wrapper) = main_world_wrapper
    {
        return wrapper;
    }

    // SAFETY: Guaranteed by the caller.
    let cell = unsafe { cell_header(wrappable) };
    if !wrapper_world.is_main_world()
        && let Some(wrapper) = world_data(vm, preferred_realm).wrappers.wrapper_for(cell)
    {
        return wrapper;
    }

    // SAFETY: Guaranteed by the caller.
    let wrapper_realm = unsafe { wrapper_realm_for_wrappable(vm, wrapper_world, preferred_realm, wrappable) };
    // NB: Choosing a realm of another world than the main one may have created it, which creates the wrapper of its
    //     Window, the global object of the realm.
    if wrapper_realm != preferred_realm
        && !wrapper_world.is_main_world()
        && let Some(wrapper) = world_data(vm, wrapper_realm).wrappers.wrapper_for(cell)
    {
        return wrapper;
    }

    // SAFETY: The realm and the wrappable are live.
    let wrapper = unsafe { create_wrapper(vm, wrapper_realm, wrappable) };

    // OPTIMIZATION: Only the wrapper of a custom element takes its prototype from the element's definition, and the
    //               element says whether it is custom without a call.
    // SAFETY: Guaranteed by the caller. A wrappable whose class is an element's is a live element.
    if unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) }.is_a(NodeClassId::Element)
        && unsafe { dom_bindings::element_of_wrappable_is_custom(wrappable) }
    {
        // Give the new wrapper of a custom element the prototype that the constructor of its definition gave it in the
        // realm of the wrapper, if there is one.
        // SAFETY: The wrappable is a live element, and the bindings run on the main thread.
        let definition = unsafe {
            let cx = OnMainThreadByContract::new();
            dom_bindings::custom_element_definition_of_element(cx, wrappable.cast().as_ref())
        };
        if let Some(prototype) = NonNull::new(definition.as_ptr())
            .and_then(|definition| custom_element_definition_prototype(definition, wrapper_realm))
        {
            let did_set_prototype = wrapper
                .internal_set_prototype_of(vm, Some(prototype))
                .expect("setting the prototype of a new wrapper does not throw");
            assert!(did_set_prototype);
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
        world_data(vm, wrapper.shape().realm())
            .wrappers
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
pub(crate) fn remember_global_object_wrapper(vm: &Vm, realm: Gc<Realm>) {
    let global_object = realm.global_object();
    agent_data(vm)
        .global_object_wrappers_of_realms_being_set_up
        .borrow_mut(vm)
        .retain(|wrapper| wrapper.as_ptr() != global_object.as_ptr());
    let global = wrappable_of(&global_object).expect("the global object of a realm of LibWeb wraps a global");
    // SAFETY: The global object is a live wrapper of the global in the realm.
    unsafe { remember_wrapper(vm, wrapper_world_of(vm, realm), global, global_object) };
}

/// Preserves the wrapper: script gave it state of its own, so it lives as long as its wrappable does from now on, and
/// is not dropped and recreated anymore. A wrapper in the main world of an object of an interface implemented in Rust,
/// whose object keeps that wrapper alive itself, and an object that wraps nothing or is outside a realm of LibWeb, are
/// left as they are.
pub(crate) fn preserve_wrapper(vm: &Vm, wrapper: Gc<Object>) {
    let realm = wrapper.shape().realm();
    let Some(wrapper_world) = wrapper_world_if_set_up(vm, realm) else {
        return;
    };
    if wrapper_world.is_main_world() {
        let Some(wrappable) = wrappable_of(&wrapper) else {
            return;
        };
        // NB: No other world keeps a wrapper of an object of an interface implemented in Rust alive, so only the main
        //     world leaves such a wrapper to its object.
        // SAFETY: The wrapper keeps its wrappable alive.
        if unsafe { is_owned_by_rust_interface_object(wrappable) } {
            return;
        }
        // SAFETY: As above.
        let main_world_wrapper = unsafe { dom_bindings::wrappable_main_world_wrapper(wrappable) };
        assert!(
            main_world_wrapper == Some(wrapper.as_non_null().cast()),
            "a wrapper in the main world is the wrapper of its wrappable there"
        );
        // SAFETY: As above, and a wrappable that no object of an interface implemented in Rust owns is a
        //         Bindings::GCAllocatedWrappable.
        unsafe { dom_bindings::preserve_wrappable_main_world_wrapper(wrappable) };
        return;
    }
    if let Some(cell) = wrapped_cell(wrapper) {
        world_data(vm, realm).wrappers.preserve_wrapper(vm, cell, wrapper);
    }
}

/// The cell that keeps the wrapper alive once the wrapper is preserved.
fn wrapped_cell(wrapper: Gc<Object>) -> Option<Gc<CellHeader>> {
    let cell = wrappable_of(&wrapper).or_else(|| {
        is_host_instance_of(&wrapper, &web_bindings_rust_interface_wrapper_host_class)
            .then(|| host_data_of(&wrapper))
            .flatten()
    })?;
    // SAFETY: The wrapper keeps the cell alive.
    Some(unsafe { cell_header(cell) })
}

/// Whether the wrapper is preserved, see preserve_wrapper().
pub(crate) fn wrapper_is_preserved(vm: &Vm, wrapper: Gc<Object>) -> bool {
    let realm = wrapper.shape().realm();
    let is_in_main_world = wrapper_world_of(vm, realm).is_main_world();
    // NB: An object of an interface implemented in Rust keeps its wrapper in the main world alive itself.
    if is_in_main_world && is_host_instance_of(&wrapper, &web_bindings_rust_interface_wrapper_host_class) {
        return true;
    }
    if is_in_main_world {
        let Some(wrappable) = wrappable_of(&wrapper) else {
            return false;
        };
        // NB: The wrappers of a Rust object that inherits from a C++ interface hold the C++ object it owns as their
        //     wrappable.
        // SAFETY: The wrapper keeps its wrappable alive.
        if unsafe { is_owned_by_rust_interface_object(wrappable) } {
            return true;
        }
        // SAFETY: As above.
        return unsafe {
            dom_bindings::wrappable_main_world_wrapper_is_preserved(wrappable)
                && dom_bindings::wrappable_main_world_wrapper(wrappable) == Some(wrapper.as_non_null().cast())
        };
    }
    wrapped_cell(wrapper).is_some_and(|cell| world_data(vm, realm).wrappers.wrapper_is_preserved(cell, wrapper))
}

/// Whether an object of an interface implemented in Rust owns the wrappable, whose wrappers are then the owner's.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
unsafe fn is_owned_by_rust_interface_object(wrappable: NonNull<c_void>) -> bool {
    let mut interface_name = 0;
    // SAFETY: Guaranteed by the caller.
    !unsafe { web_bindings_wrappable_rust_interface_owner(wrappable.as_ptr(), &raw mut interface_name) }.is_null()
}

/// The wrapper of the wrappable in the main world, if it has one.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
pub(crate) unsafe fn main_world_wrapper(wrappable: NonNull<c_void>) -> Option<Gc<Object>> {
    // SAFETY: Guaranteed by the caller, and the weak reference holds a live wrapper.
    unsafe { dom_bindings::wrappable_main_world_wrapper(wrappable).map(|wrapper| Gc::from_non_null(wrapper.cast())) }
}

/// Sets the prototype of the wrapper of the wrappable in the main world, if it has one, to the prototype, for the HTML
/// element constructors, which set the prototype of the custom element that they construct. Only a prototype of the
/// main world goes on a wrapper of the main world: one from another world, as custom element construction in an
/// isolated world makes, leaves the wrapper alone, as does a realm that is still being set up.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
pub(crate) unsafe fn set_prototype_of_main_world_wrapper(
    vm: &Vm,
    wrappable: NonNull<c_void>,
    prototype: Gc<Object>,
) -> ThrowCompletionOr<()> {
    // SAFETY: Guaranteed by the caller.
    let Some(wrapper) = (unsafe { main_world_wrapper(wrappable) }) else {
        return Ok(());
    };
    let is_in_main_world = |object: Gc<Object>| {
        wrapper_world_if_set_up(vm, object.shape().realm()).is_some_and(|world| world.is_main_world())
    };
    if !is_in_main_world(wrapper) || !is_in_main_world(prototype) {
        return Ok(());
    }
    wrapper.internal_set_prototype_of(vm, Some(prototype)).map(|_| ())
}

/// Sets up the web interfaces of a global, a wrappable that has a wrapper in the main world, in the realm of that
/// wrapper, whose global object it is: the interfaces exposed to the global and the members of its interface, whose
/// Web::Bindings::InterfaceName is `interface_name`.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable of the interface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_initialize_web_interfaces(wrappable: NonNull<c_void>, interface_name: u16) {
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe { main_world_wrapper(wrappable) }.expect("the global has a wrapper in the main world");
    // NB: Only the realm of the main world sets the web interfaces of a global up this way.
    let realm = wrapper.shape().realm();
    crate::bindings::intrinsics::initialize_global_object(Vm::of_this_thread(), realm, interface_name);
}

/// The settings object of the realm of the wrapper of the wrappable in the main world, which it must have, for C++.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_main_world_wrapper_settings_object(wrappable: NonNull<c_void>) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe { main_world_wrapper(wrappable) }.expect("the wrappable has a wrapper in the main world");
    // NB: The data of the realm keeps its settings object alive.
    crate::bindings::environment_settings_object::relevant_settings_object(wrapper).as_ptr()
}

/// Whether the cell is of the realm of the wrapper of the wrappable in the main world, which it must have, for C++:
/// the realm itself, or an object whose shape has that realm.
///
/// # Safety
///
/// `cell` must be a live cell, an object if `cell_is_object` is true, and `wrappable` the start of the cell of a live
/// Bindings::Wrappable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_is_of_main_world_wrapper_realm(
    cell: NonNull<c_void>,
    cell_is_object: bool,
    wrappable: NonNull<c_void>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let wrapper = unsafe { main_world_wrapper(wrappable) }.expect("the wrappable has a wrapper in the main world");
    let realm = wrapper.shape().realm();
    if cell.as_ptr() == realm.as_ptr().cast() {
        return true;
    }
    // SAFETY: Guaranteed by the caller.
    cell_is_object && unsafe { Gc::<Object>::from_non_null(cell.cast()) }.shape().realm() == realm
}

/// Whether the object holds the cell as its host data, as the wrapper of an object implemented in Rust does, for C++.
///
/// # Safety
///
/// `object` must be a live object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_is_wrapper_with_host_data(
    object: NonNull<c_void>,
    host_data: NonNull<c_void>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let object = unsafe { Gc::<Object>::from_non_null(object.cast()) };
    host_data_of(&object) == Some(host_data)
}

/// Invalidates the property lookup caches of the wrapper of the wrappable in the main world, if it has one, for the DOM
/// hooks of libweb_rust.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_invalidate_property_lookup_caches_of_main_world_wrapper(
    wrappable: NonNull<c_void>,
) {
    // SAFETY: Guaranteed by the caller.
    if let Some(wrapper) = unsafe { main_world_wrapper(wrappable) } {
        // SAFETY: The wrapper is live.
        wrapper.invalidate_property_lookup_caches(unsafe { vm_of_cell(wrapper.as_ptr().cast()) });
    }
}

/// Clears the value that the wrapper of the wrappable in the main world, if it has one, cached for the accessor of
/// the name, for C++.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable, and `name` must point to `name_length`
/// bytes of UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_clear_cached_accessor_value_of_main_world_wrapper(
    wrappable: NonNull<c_void>,
    name: *const u8,
    name_length: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let Some(wrapper) = (unsafe { main_world_wrapper(wrappable) }) else {
        return;
    };
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { core::str::from_utf8_unchecked(ak::slice_from_raw_parts(name, name_length)) };
    // SAFETY: The wrapper is live.
    let vm = unsafe { vm_of_cell(wrapper.as_ptr().cast()) };
    wrapper.clear_cached_accessor_value(vm, &PropertyKey::from_utf8(name));
}

/// The preserve_identity hook of wrappers: script made the identity of the wrapper outlive the references to it, so the
/// wrapper must not be dropped and recreated anymore.
///
/// # Safety
///
/// `wrapper` must be a live object.
pub(crate) unsafe extern "C" fn web_bindings_preserve_identity_of_platform_object(wrapper: *mut JSObject) {
    // SAFETY: Guaranteed by the caller.
    let (wrapper, vm) = unsafe { (object_from_abi(wrapper), vm_of_cell(wrapper.cast_const().cast())) };
    preserve_wrapper(vm, wrapper);
}

/// Preserves the wrapper so that an own property that script added to it stays alive as long as the object it wraps
/// does.
pub(crate) fn preserve_wrapper_after_adding_an_own_property(vm: &Vm, wrapper: Gc<Object>) {
    if wrapper_world_if_set_up(vm, wrapper.shape().realm()).is_none() || wrapped_cell(wrapper).is_none() {
        return;
    }
    preserve_wrapper(vm, wrapper);
    // NB: Preservation is one-shot and sticky (append-only per wrapper), so once a non-legacy wrapper has been preserved
    //     there is no reason to keep routing its expando writes through the slow add-own-property path: clearing the
    //     flag lets subsequent adds use the AddOwnProperty inline cache. Legacy platform objects keep the slow path,
    //     since their named-property visibility is impl-data-dependent rather than shape-dependent and must not be
    //     bypassed by the cache.
    let is_legacy_platform_object = host_class_of(&wrapper).is_some_and(|host_class| !host_class.user_data.is_null());
    if !is_legacy_platform_object {
        wrapper.clear_requires_slow_add_own_property();
    }
}

/// The wrappers that a wrapper world other than the main one remembers, which the data of the world holds:
/// the wrapper of each object of the world that has one there, by the identity hash of the object's cell, which stays
/// the same wherever the collector moves the cell. Both sides of an entry are weak, so that the map keeps neither the
/// object nor the wrapper alive. An entry whose object or wrapper died stays until the map prunes it, and an entry of a
/// live object whose wrapper died takes the object's next wrapper, so a wrapper needs no finalizer to be forgotten.
///
/// The world also keeps the wrappers it preserves, as ephemerons: a preserved wrapper is alive while its object is.
#[derive(Default)]
pub(crate) struct WorldWrappers {
    entries: RefCell<HashMap<u32, Vec<WorldWrapper>>>,
    entry_count: Cell<usize>,
    entry_count_to_prune_at: Cell<usize>,
    preserved: RefCell<Vec<WorldWrapper>>,
    preserved_count_to_prune_at: Cell<usize>,
}

// SAFETY: Visits each preserved wrapper as reachable only while its object is. The weak references of the entries
//         follow both cells wherever a collection moves them, and forget them once they die.
unsafe impl Trace for WorldWrappers {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        for entry in self.preserved.borrow().iter() {
            if let (Some(cell), Some(wrapper)) = (entry.cell.get(), entry.wrapper.get()) {
                visitor.visit_ephemeron_cell(cell, wrapper);
            }
        }
    }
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

    /// Keeps the wrapper of the cell alive while the cell is.
    pub(crate) fn preserve_wrapper(&self, vm: &Vm, cell: Gc<CellHeader>, wrapper: Gc<Object>) {
        if self.wrapper_is_preserved(cell, wrapper) {
            return;
        }
        let entry = WorldWrapper {
            cell: GcWeak::new(vm.heap(), cell),
            wrapper: GcWeak::new(vm.heap(), wrapper),
        };
        let mut preserved = self.preserved.borrow_mut();
        if preserved.len() >= self.preserved_count_to_prune_at.get() {
            preserved.retain(WorldWrapper::is_live);
            self.preserved_count_to_prune_at
                .set((preserved.len() * 2).max(Self::MINIMUM_ENTRY_COUNT_TO_PRUNE_AT));
        }
        preserved.push(entry);
    }

    /// Whether the world keeps the wrapper of the cell alive.
    pub(crate) fn wrapper_is_preserved(&self, cell: Gc<CellHeader>, wrapper: Gc<Object>) -> bool {
        self.preserved
            .borrow()
            .iter()
            .any(|entry| entry.cell.get() == Some(cell) && entry.wrapper.get() == Some(wrapper))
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

/// The relevant global object of the wrappable, given as its Bindings::Wrappable, if it is a Window that LibWeb knows:
/// the wrappable itself if it is a Window, the global object of the relevant realm of a node, or else the relevant global
/// that the wrappable says it has.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
unsafe fn relevant_window(wrappable: NonNull<c_void>) -> Option<NonNull<c_void>> {
    // SAFETY: Guaranteed by the caller.
    if unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) }.is_a(NodeClassId::Node) {
        // NB: The relevant realm of a node is the realm of the relevant settings object of its node document.
        // SAFETY: The wrappable is a live node.
        let settings_object = unsafe { web_bindings_relevant_settings_object_of_node_document(wrappable.as_ptr()) };
        // SAFETY: LibWeb returns a live settings object.
        let relevant_realm = unsafe { realm_execution_context_of_raw_settings_object(settings_object).as_ref() }
            .realm()
            .expect("a settings object has a realm");
        return window_of_realm(relevant_realm);
    }
    // SAFETY: Guaranteed by the caller.
    if unsafe { is_window(wrappable) } {
        return Some(wrappable);
    }
    // SAFETY: Guaranteed by the caller.
    NonNull::new(unsafe { web_bindings_wrappable_relevant_global_impl(wrappable.as_ptr()) })
        // SAFETY: LibWeb returns a live Bindings::Wrappable.
        .filter(|global| unsafe { is_window(*global) })
}

/// A new wrapper of the wrappable in the realm, or the wrapper in the realm's world of the object of an interface
/// implemented in Rust that owns it.
///
/// # Safety
///
/// `realm` must be a live realm of LibWeb in `vm`, and `wrappable` the start of the cell of a live Bindings::Wrappable.
pub(crate) unsafe fn create_wrapper(vm: &Vm, realm: Gc<Realm>, wrappable: NonNull<c_void>) -> Gc<Object> {
    let mut interface_name = 0;
    // SAFETY: Guaranteed by the caller.
    let class_id = unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) };
    // OPTIMIZATION: No node is owned by an object of an interface implemented in Rust: only RustEventTarget and
    //               CSSStyleDeclaration override Wrappable::rust_interface_owner(), and neither of them is a node. A
    //               new wrapper of a node needs no call into C++ to ask.
    let owner = if class_id.is_a(NodeClassId::Node) {
        // OPTIMIZATION: Once the realm keeps the shape of the wrappers of the interface of a node whose wrappers are
        //               created with nothing more, the wrapper is created with it right away.
        let interface_name = web_bindings_node_wrapper_interface_names[class_id.index()];
        if interface_name != 0
            // SAFETY: Guaranteed by the caller, and the table gives the interface of the node, whose wrappers are
            //         created with nothing beyond the shape that the realm keeps for them.
            && let Some(wrapper) = unsafe {
                create_wrapper_of_cpp_interface_with_shape_kept_in_realm(vm, realm, interface_name, wrappable)
            }
        {
            return wrapper.upcast();
        }
        core::ptr::null_mut()
    } else {
        // SAFETY: Guaranteed by the caller.
        unsafe { web_bindings_wrappable_rust_interface_owner(wrappable.as_ptr(), &raw mut interface_name) }
    };
    if !owner.is_null() {
        // SAFETY: The realm is live, and LibWeb returns the live cell of an object of the interface.
        let wrapper = unsafe { wrap_rust_interface_object(realm.as_ptr().cast(), interface_name, owner) };
        let wrapper = NonNull::new(wrapper.cast::<Object>()).expect("a wrapper of the owner is created");
        // SAFETY: The wrapper is live, and the caller's local keeps it alive until its world remembers it.
        return unsafe { Gc::from_non_null(wrapper) };
    }

    // OPTIMIZATION: The interface of a node is in the table by its class, without a virtual call.
    // NB: An object that is no node can keep an id of its own where a node keeps its class id, as a range does, which
    //     is past the class ids.
    let interface_name = match web_bindings_node_interface_names.get(class_id.index()) {
        Some(&interface_name) if interface_name != 0 => interface_name,
        // SAFETY: Guaranteed by the caller.
        _ => unsafe { web_bindings_wrappable_interface_name(wrappable.as_ptr()) },
    };
    // SAFETY: Guaranteed by the caller, and C++ gives the interface of the wrappable.
    unsafe { create_wrapper_of_cpp_interface(vm, realm, interface_name, wrappable) }.upcast()
}

/// The realm that a new wrapper of the wrappable in the world is created in, so that the wrapper is the same whichever
/// realm of the world asks for it first: in the main world, the relevant realm of the wrappable where that is in the
/// world; in any other world, the realm that the relevant global object of the wrappable, if that is a Window, has in
/// the world, which this creates if there is none. A Window's own wrapper in such a world is the global object of that
/// realm. Without a relevant Window that LibWeb knows, the wrapper is created in the preferred realm.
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
        // SAFETY: Guaranteed by the caller.
        let Some(window) = (unsafe { relevant_window(wrappable) }) else {
            return preferred_realm;
        };
        // OPTIMIZATION: The preferred realm is in the world, so one whose global object is the Window is its realm.
        if wrappable_of(&preferred_realm.global_object()) == Some(window) {
            return preferred_realm;
        }
        // SAFETY: The relevant global object of a live wrappable is live.
        return unsafe { realm_of_world_for_window(vm, wrapper_world, window) };
    }

    // SAFETY: Guaranteed by the caller.
    if unsafe { dom_bindings::node_class_id_of_wrappable(wrappable) }.is_a(NodeClassId::Node) {
        // NB: The relevant realm of a node is the realm of the relevant settings object of its node document, whose
        //     global object is the relevant global object of the node document.
        // SAFETY: The wrappable is a live node.
        let settings_object = unsafe { web_bindings_relevant_settings_object_of_node_document(wrappable.as_ptr()) };
        // SAFETY: LibWeb returns a live settings object.
        let relevant_realm = unsafe { realm_execution_context_of_raw_settings_object(settings_object).as_ref() }
            .realm()
            .expect("a settings object has a realm");
        // OPTIMIZATION: The preferred realm is in the world, so a relevant realm that is the preferred one needs no
        //               look at its world.
        if relevant_realm == preferred_realm {
            return relevant_realm;
        }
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
