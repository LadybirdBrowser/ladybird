/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The realms of the wrapper worlds other than the main one. Such a world spans the Windows of its agent, as the main
//! world does: each Window has a realm of its own in the world, whose global object is the wrapper of the Window in the
//! world. The first time that script of the world needs that realm, this creates it, which runs no script.
//!
//! The principal realm of the Window, the realm of its wrapper in the main world, keeps the realms of the Window in the
//! other worlds alive, so that the globals and the expandos that script of a world gave the Window live as long as the
//! Window does. A navigation of a browsing context to another Window leaves the realms of the old Window to it: the new
//! Window gets realms of its own, on demand.

use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::OnMainThreadByContract;

use libjs_rust::api::{EmbedderCell, Gc, Realm, Trace, Vm, wrappable_of};
use libweb_rust::dom::bindings::{self as dom_bindings, EventTargetCell};

use crate::bindings::realm_data::{WrapperWorld, realm_data, wrapper_world_of};
use crate::bindings::wrapper::main_world_wrapper;
use crate::html::environments::{
    RealmExecutionContext, initialize_window_web_interfaces, realm_execution_context_of_cell,
};
use crate::html::window_proxy::follow_window_of_global_this_value;

unsafe extern "C" {
    /// Creates a new realm of the Web::Bindings::WrapperWorld, a world other than the main one, for the Window, given as
    /// its Bindings::Wrappable. Returns its RealmExecutionContext cell. Setting the host defined data of the realm up
    /// registers it, see register_realm_of_world().
    fn web_bindings_create_a_realm_of_wrapper_world_for_window(
        window: NonNull<c_void>,
        wrapper_world: *mut c_void,
    ) -> NonNull<c_void>;
}

/// The realm that a Window has in a wrapper world other than the main one, which the data of the principal realm of the
/// Window keeps.
#[derive(Trace)]
pub(crate) struct WorldRealm {
    /// NB: The realm keeps its world alive.
    #[gc(untraced)]
    world: WrapperWorld,
    execution_context: Gc<EmbedderCell<RealmExecutionContext>>,
}

/// Whether the Bindings::Wrappable is a Window.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
pub(crate) unsafe fn is_window(wrappable: NonNull<c_void>) -> bool {
    // SAFETY: Guaranteed by the caller, and an event target starts with its EventTargetCell.
    unsafe {
        dom_bindings::wrappable_is_event_target(wrappable)
            && dom_bindings::event_target_is_window(
                OnMainThreadByContract::new(),
                wrappable.cast::<EventTargetCell>().as_ref(),
            )
    }
}

/// The Window that the global object of the realm wraps, given as its Bindings::Wrappable, if it is a Window.
pub(crate) fn window_of_realm(realm: Gc<Realm>) -> Option<NonNull<c_void>> {
    // SAFETY: The global object keeps the global that it wraps alive.
    wrappable_of(&realm.global_object()).filter(|global| unsafe { is_window(*global) })
}

/// The principal realm of the Window, given as its Bindings::Wrappable: the realm of its wrapper in the main world.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window.
pub(crate) unsafe fn principal_realm_of_window(window: NonNull<c_void>) -> Gc<Realm> {
    // SAFETY: Guaranteed by the caller.
    unsafe { main_world_wrapper(window) }
        .expect("a Window has a wrapper in its principal realm")
        .shape()
        .realm()
}

/// The realm execution context of the realm that the Window has in the world, if it has one.
fn find_world_realm(
    vm: &Vm,
    principal_realm: Gc<Realm>,
    world: WrapperWorld,
) -> Option<Gc<EmbedderCell<RealmExecutionContext>>> {
    realm_data(vm, principal_realm)
        .world_realms
        .borrow()
        .iter()
        .find(|world_realm| world_realm.world == world)
        .map(|world_realm| world_realm.execution_context)
}

/// Registers the new realm of the realm execution context, a RealmExecutionContext cell, with the Window that its global
/// object wraps, if the realm is of a world other than the main one, once LibWeb set the host defined data of the realm
/// up. The Window keeps the realm alive from now on, and before LibWeb sets up the web interfaces in the realm, so that
/// the wrappers that doing so creates find the realm.
pub(crate) fn register_realm_of_world(vm: &Vm, realm: Gc<Realm>, execution_context: NonNull<c_void>) {
    let world = wrapper_world_of(vm, realm);
    if world.is_main_world() {
        return;
    }
    let window = wrappable_of(&realm.global_object()).expect("the global object of a realm of LibWeb wraps a global");
    // SAFETY: A realm of a world other than the main one is the realm of a Window, which its global object keeps alive.
    let principal_realm = unsafe { principal_realm_of_window(window) };
    assert!(
        find_world_realm(vm, principal_realm, world).is_none(),
        "a Window has one realm in a wrapper world"
    );
    // SAFETY: LibWeb passes the live RealmExecutionContext cell of the realm.
    let execution_context = unsafe { Gc::from_non_null(execution_context.cast()) };
    realm_data(vm, principal_realm)
        .world_realms
        .borrow_mut(vm)
        .push(WorldRealm {
            world,
            execution_context,
        });
}

/// The realm execution context, a RealmExecutionContext cell, of the realm that the Window, given as its
/// Bindings::Wrappable, has in the world, a world other than the main one, which this creates if the Window has none.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window.
pub(crate) unsafe fn realm_execution_context_of_world_for_window(
    vm: &Vm,
    world: WrapperWorld,
    window: NonNull<c_void>,
) -> Gc<EmbedderCell<RealmExecutionContext>> {
    assert!(
        !world.is_main_world(),
        "a Window has one realm in the main world, its principal realm"
    );
    // SAFETY: Guaranteed by the caller.
    let principal_realm = unsafe { principal_realm_of_window(window) };
    if let Some(execution_context) = find_world_realm(vm, principal_realm, world) {
        return execution_context;
    }
    // SAFETY: Guaranteed by the caller, and the world is live.
    let execution_context = unsafe { web_bindings_create_a_realm_of_wrapper_world_for_window(window, world.as_ptr()) };
    // SAFETY: LibWeb returns the live RealmExecutionContext cell of the new realm.
    let realm = unsafe { realm_execution_context_of_cell(execution_context).as_ref() }
        .realm()
        .expect("a realm execution context has a realm");
    initialize_window_web_interfaces(realm);
    follow_window_of_global_this_value(vm, realm);
    find_world_realm(vm, principal_realm, world).expect("creating a realm of a world for a Window registers it")
}

/// The realm that the Window, given as its Bindings::Wrappable, has in the world, a world other than the main one,
/// which this creates if the Window has none.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window.
pub(crate) unsafe fn realm_of_world_for_window(vm: &Vm, world: WrapperWorld, window: NonNull<c_void>) -> Gc<Realm> {
    // SAFETY: Guaranteed by the caller.
    let execution_context = unsafe { realm_execution_context_of_world_for_window(vm, world, window) };
    // SAFETY: The cell is live, and keeps the context and its realm alive.
    unsafe { realm_execution_context_of_cell(execution_context.as_non_null().cast()).as_ref() }
        .realm()
        .expect("a realm execution context has a realm")
}

/// realm_execution_context_of_world_for_window(), for C++.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window, and `wrapper_world` a live Web::Bindings::WrapperWorld
/// other than the main one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_realm_execution_context_of_wrapper_world_for_window(
    window: NonNull<c_void>,
    wrapper_world: NonNull<c_void>,
) -> NonNull<c_void> {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    unsafe { realm_execution_context_of_world_for_window(vm, WrapperWorld::other_than_main(wrapper_world), window) }
        .as_non_null()
        .cast()
}

/// realm_of_world_for_window(), for C++.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window, and `wrapper_world` a live Web::Bindings::WrapperWorld
/// other than the main one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_realm_of_wrapper_world_for_window(
    window: NonNull<c_void>,
    wrapper_world: NonNull<c_void>,
) -> NonNull<c_void> {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    unsafe { realm_of_world_for_window(vm, WrapperWorld::other_than_main(wrapper_world), window) }
        .as_non_null()
        .cast()
}
