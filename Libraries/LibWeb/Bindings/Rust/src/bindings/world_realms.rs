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
use libweb_rust::html::environments::CrossOriginIsolationMode;
use libweb_rust::html::window_proxy::WindowProxyCore;

use crate::bindings::global_object::CppWindow;
use crate::bindings::realm_data::realm_data;
use crate::bindings::wrapper::main_world_wrapper;
use crate::bindings::wrapper_world::WrapperWorld;
use crate::html::environments::{
    RealmExecutionContext, create_a_new_javascript_realm, initialize_window_web_interfaces,
    set_host_defined_of_new_realm,
};
use crate::html::window_proxy::{follow_window_of_global_this_value, window_proxy_for};

/// The realm that a Window has in a wrapper world other than the main one, which the data of the principal realm of the
/// Window keeps.
#[derive(Trace)]
pub(crate) struct WorldRealm {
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

/// Creates a new realm of the world, a world other than the main one, for the Window, which has none in it. The Window
/// keeps the realm alive.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window.
unsafe fn create_a_realm_of_world_for_window(
    vm: &Vm,
    world: WrapperWorld,
    window: NonNull<c_void>,
) -> Gc<EmbedderCell<RealmExecutionContext>> {
    // SAFETY: Guaranteed by the caller.
    let cpp_window = unsafe { CppWindow::from_raw(window.as_ptr()) };
    let settings_object = cpp_window.relevant_settings_object();
    let window_proxy = cpp_window
        .associated_document_if_any()
        .and_then(|document| document.browsing_context())
        // SAFETY: The browsing context keeps its WindowProxy alive.
        .map(|browsing_context| unsafe { window_proxy_for(browsing_context.window_proxy(), world) });
    // SAFETY: The Window and the WindowProxy are live.
    let execution_context = unsafe {
        create_a_new_javascript_realm(
            vm,
            settings_object.core().agent_cluster_cross_origin_isolation_mode() == CrossOriginIsolationMode::None,
            window,
            window_proxy,
        )
    };
    set_host_defined_of_new_realm(vm, execution_context, &settings_object, world);

    let principal_realm = cpp_window.realm();
    assert!(
        find_world_realm(vm, principal_realm, world).is_none(),
        "a Window has one realm in a wrapper world"
    );
    // NB: Setting up the web interfaces in the realm creates wrappers, which find the realm here.
    realm_data(vm, principal_realm)
        .world_realms
        .borrow_mut(vm)
        .push(WorldRealm {
            world,
            execution_context,
        });
    let realm = execution_context.realm();
    initialize_window_web_interfaces(realm);
    follow_window_of_global_this_value(vm, realm);
    execution_context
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
    // SAFETY: Guaranteed by the caller.
    unsafe { create_a_realm_of_world_for_window(vm, world, window) }
}

/// The realm that the Window, given as its Bindings::Wrappable, has in the world, a world other than the main one,
/// which this creates if the Window has none.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window.
pub(crate) unsafe fn realm_of_world_for_window(vm: &Vm, world: WrapperWorld, window: NonNull<c_void>) -> Gc<Realm> {
    // SAFETY: Guaranteed by the caller.
    unsafe { realm_execution_context_of_world_for_window(vm, world, window) }.realm()
}

/// Whether the Window with the principal realm has a realm in a world other than the main one.
pub(crate) fn has_realms_of_other_worlds(vm: &Vm, principal_realm: Gc<Realm>) -> bool {
    !realm_data(vm, principal_realm).world_realms.borrow().is_empty()
}

/// Lets go of the realm that the Window has in the world, which was only made to look at. The next Window of the
/// browsing context gets none in it.
pub(crate) fn forget_realm_of_world(vm: &Vm, window: &CppWindow, world: WrapperWorld) {
    realm_data(vm, window.realm())
        .world_realms
        .borrow_mut(vm)
        .retain(|world_realm| world_realm.world != world);
    if let Some(browsing_context) = window.browsing_context() {
        // SAFETY: The browsing context keeps its WindowProxy alive, which is of the main world.
        unsafe { WindowProxyCore::of(browsing_context.window_proxy()) }.remove_other_world_window_proxy(world.cell());
    }
}

/// realm_execution_context_of_world_for_window(), for C++.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window, and `wrapper_world` the live cell of a wrapper
/// world other than the main one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_realm_execution_context_of_wrapper_world_for_window(
    window: NonNull<c_void>,
    wrapper_world: NonNull<c_void>,
) -> NonNull<c_void> {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    unsafe { realm_execution_context_of_world_for_window(vm, WrapperWorld::from_cell(wrapper_world), window) }
        .as_non_null()
        .cast()
}

/// realm_of_world_for_window(), for C++.
///
/// # Safety
///
/// `window` must be the start of the cell of a live Window, and `wrapper_world` the live cell of a wrapper
/// world other than the main one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_realm_of_wrapper_world_for_window(
    window: NonNull<c_void>,
    wrapper_world: NonNull<c_void>,
) -> NonNull<c_void> {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    unsafe { realm_of_world_for_window(vm, WrapperWorld::from_cell(wrapper_world), window) }
        .as_non_null()
        .cast()
}
