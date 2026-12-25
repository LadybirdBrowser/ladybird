/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The check at the boundary between LibWeb and script that script of one wrapper world never receives an object of
//! another world: the bindings run it on what their native functions return or throw, on what the legacy platform
//! objects expose as indexed and named properties, on the child navigables that WindowProxy objects expose, on the
//! arguments of the callbacks they invoke, and on the values they settle promises with. An object of another world
//! there is a bug in LibWeb that would let script of one world reach the objects of another, so the check stops the
//! process at that point instead of letting the object through.
//!
//! Settling a promise is the one place that converts instead: steps that pass on what one promise settled with to
//! another, as the reason of a handler that script gave NavigateEvent.intercept() to the promises of the navigation,
//! may take a value of one world to a promise of another. The promise then settles with what script of its world may
//! see, as for a stored value: the wrapper of the same platform object, a promise that mirrors a promise, a structured
//! clone of any other object, or null if that object cannot be cloned.
//!
//! The check costs a tag test and a compare of realms when the object is of the receiving realm. Only an object of
//! another realm takes the slow path, which compares the wrapper worlds of the two realms: same-origin frames are
//! realms of the same world, and they may share objects.

use libjs_rust::api::{Gc, Realm, ThrowCompletionOr, Value, Vm};

use crate::bindings::realm_data::wrapper_world_if_set_up;
use crate::bindings::wrapper_world::WrapperWorld;

/// raw_native!() for a native function of LibWeb that script calls: the function that it makes checks that what the
/// native function returns or throws is of the wrapper world of the realm of the function, which is the current realm.
///
/// NB: A native function that hands script values of other worlds on purpose is a test hook. It uses raw_native!()
///     directly, see [ReturnsValuesOfOtherWorlds] in Meta/Generators/libweb_bindings/REALM_POLICY.md.
macro_rules! web_native {
    ($function:expr) => {
        libjs_rust::api::raw_native!(
            |vm: &libjs_rust::api::Vm| -> libjs_rust::api::ThrowCompletionOr<libjs_rust::api::Value> {
                let completion = $function(vm);
                $crate::bindings::world_boundary::verify_completion_of_native_function(
                    vm,
                    &completion,
                    "the result of the native function",
                    concat!(module_path!(), "::", stringify!($function)),
                );
                completion
            }
        )
    };
}

pub(crate) use web_native;

/// Verifies that the value that a native function returns or throws is of the wrapper world of the current realm,
/// which is the realm of the function, if it is an object. `checkpoint` and `name` say which function it is, for the
/// message of a failure.
#[inline(always)]
#[track_caller]
pub(crate) fn verify_completion_of_native_function(
    vm: &Vm,
    completion: &ThrowCompletionOr<Value>,
    checkpoint: &'static str,
    name: &'static str,
) {
    let value = match completion {
        Ok(value) => *value,
        Err(throw) => throw.value(),
    };
    if !value.is_object() {
        return;
    }
    let value_realm = value.as_object().shape().realm();
    if Some(value_realm) == vm.current_realm() {
        return;
    }
    let realm = vm.current_realm().expect("a native function runs in a realm");
    verify_realms_are_of_same_world(vm, realm, value_realm, checkpoint, &|| name.into());
}

/// Verifies that the value that LibWeb hands script of the realm is of the wrapper world of the realm, if it is an
/// object. `checkpoint` and what `name` returns say where LibWeb hands it over, for the message of a failure.
#[inline(always)]
#[track_caller]
pub(crate) fn verify_value_is_of_world_of_realm(
    vm: &Vm,
    realm: Gc<Realm>,
    value: Value,
    checkpoint: &'static str,
    name: &dyn Fn() -> String,
) {
    if !value.is_object() {
        return;
    }
    let value_realm = value.as_object().shape().realm();
    if value_realm == realm {
        return;
    }
    verify_realms_are_of_same_world(vm, realm, value_realm, checkpoint, name);
}

/// The wrapper world of a realm, as the check sees it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WorldOfRealm {
    /// The empty realm, which holds the WindowProxy objects of the main world for Windows of other processes and
    /// nothing else, see Vm::empty_realm().
    AnyMainWorld,
    World(WrapperWorld),
    /// A realm that has no wrapper world: one that LibWeb has yet to finish setting up, or one that it created to run
    /// steps in a new global object, see crate::bindings::new_global_object, which hands script no objects.
    None,
}

impl WorldOfRealm {
    fn description(self) -> &'static str {
        match self {
            Self::AnyMainWorld => "the empty realm",
            Self::World(world) if world.is_main_world() => "a main world",
            Self::World(_) => "a world other than a main one",
            Self::None => "a realm without a world",
        }
    }
}

fn world_of_realm(vm: &Vm, realm: Gc<Realm>) -> WorldOfRealm {
    if realm == vm.empty_realm() {
        return WorldOfRealm::AnyMainWorld;
    }
    wrapper_world_if_set_up(vm, realm).map_or(WorldOfRealm::None, WorldOfRealm::World)
}

#[cold]
#[inline(never)]
#[track_caller]
fn verify_realms_are_of_same_world(
    vm: &Vm,
    realm: Gc<Realm>,
    value_realm: Gc<Realm>,
    checkpoint: &'static str,
    name: &dyn Fn() -> String,
) {
    // NB: Script of a realm without a wrapper world never receives objects from LibWeb, and LibWeb never hands script
    //     objects of such a realm, so either fails closed: no world is no world of the other realm.
    let (world, value_world) = (world_of_realm(vm, realm), world_of_realm(vm, value_realm));
    let is_same_world = match (world, value_world) {
        (WorldOfRealm::World(world), WorldOfRealm::World(value_world)) => world == value_world,
        (WorldOfRealm::AnyMainWorld, WorldOfRealm::World(world))
        | (WorldOfRealm::World(world), WorldOfRealm::AnyMainWorld) => world.is_main_world(),
        (WorldOfRealm::AnyMainWorld, WorldOfRealm::AnyMainWorld) => true,
        (WorldOfRealm::None, _) | (_, WorldOfRealm::None) => false,
    };
    if is_same_world {
        return;
    }
    let name = name();
    let separator = if name.is_empty() { "" } else { " " };
    panic!(
        "LibWeb hands script an object of another wrapper world: {}{}{} (script of {}, an object of {})",
        checkpoint,
        separator,
        name,
        world.description(),
        value_world.description()
    );
}
