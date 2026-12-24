/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the API script of the legacy user scripts of Manifest V2 gets of a user script that is about to run, in the
//! script object of userScripts.onBeforeScript: its global, and the functions that give it values.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy/onBeforeScript
//!
//! The API script runs in the wrapper world of the content scripts of its extension, which has the API of the
//! extension, and the user script in a wrapper world of its own. No object of one of the two worlds ever reaches script
//! of the other: each value that passes between them is converted for the world that it goes to.
//! - A primitive stays as it is.
//! - A platform object becomes the wrapper of the same platform object in the other world.
//! - A promise becomes a promise of the other world that settles as it does, with the value or the reason converted.
//! - A plain object or an array of the API script becomes a copy in the world of the user script, of its own enumerable
//!   data properties, each converted in turn, and a function of the API script a function that calls it with `this`
//!   and the arguments converted for the API script, and returns its result converted back. Any other object of the
//!   API script is refused, so that the user script never reaches into an object of the API script.
//! - An array of the user script, or a plain object whose own properties are all enumerable data properties, becomes a
//!   copy in the world of the API script in the same way. Any other object of the user script, as a function, its
//!   global, a namespace such as JSON or an instance of a class, becomes a handle: a Proxy of the world of the API
//!   script whose every trap does the operation on the object, with the values converted. A handle of a function calls
//!   or constructs it.
//! - An object that is reached twice in one value is copied once, so that a copy has the shape of what it copies.
//!
//! The target of a handle is a shadow, an object of the world of the API script that stands in for the object of the
//! user script in the checks of the invariants of a Proxy, as membranes do: a property that is not configurable is
//! defined on the shadow as it is reported, and the shadow is made non-extensible with the object. The checks never
//! compare an object of one world with one of the other.
//!
//! Copying reads only the descriptors of the properties of objects that are ordinary, and a Proxy is refused, so no
//! getter and no other script of the world that gives a value runs while it is converted. Script of the user script
//! only runs as the API script uses a handle, as by reading a property whose getter runs.
//! The same function or object gets the same function or handle each time that it passes, for as long as both live,
//! and a function or handle that passes back is what it stands for again.
//! The `global` of the script object is the handle of the WindowProxy of the user script.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    Array, BoundFunction, ErrorKind, FunctionObject, Gc, MarkedVec, NativeFunction, Object, PrimitiveString, Promise,
    PropertyDescriptor, PropertyKey, PropertyLookupPhase, ProxyObject, Realm, Throw, ThrowCompletionOr, Trace, Value,
    Vm, WeakMap, call, construct, create_list_from_array_like, from_property_descriptor, to_property_descriptor,
};

use crate::bindings::callback::CallbackFunction;
use crate::bindings::world::same_platform_object_in_realm;

/// How deep a value that passes between the two worlds may nest, and how many properties all its objects may have.
const MAX_DEPTH: usize = 64;
const MAX_PROPERTIES: usize = 1 << 20;

/// The message of what an exported function throws for an object of the API script that it threw.
// INTEROP: As in other browsers, so that the user script learns nothing of the error of the API script.
const UNEXPECTED_ERROR: &str = "An unexpected apiScript error occurred";

/// The two worlds of a user script, and what stands in each for the objects of the other. The caches are weak, and
/// each user script that runs has a membrane of its own.
#[derive(Clone, Copy, Trace)]
struct Membrane {
    api_script_realm: Gc<Realm>,
    user_script_realm: Gc<Realm>,
    /// The functions of the user script that stand for functions of the API script, by function.
    into_user_script: Gc<WeakMap>,
    /// The handles, and promises, of the API script that stand for objects of the user script, by object.
    into_api_script: Gc<WeakMap>,
    /// What each function or handle of the two caches stands for.
    targets: Gc<WeakMap>,
    /// The object of the user script that the shadow target of each handle stands for.
    shadows: Gc<WeakMap>,
    /// The handler of the handles, an object that no script sees, with the traps.
    handler: Gc<Object>,
}

/// The world that a value goes to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    IntoUserScript,
    IntoApiScript,
}

/// What one conversion of a value has used of its limit on properties, and the copies that it made, by object.
struct Conversion {
    properties: usize,
    copies: Option<Gc<WeakMap>>,
}

impl Membrane {
    fn realm_of(self, direction: Direction) -> Gc<Realm> {
        match direction {
            Direction::IntoUserScript => self.user_script_realm,
            Direction::IntoApiScript => self.api_script_realm,
        }
    }

    fn cache_of(self, direction: Direction) -> Gc<WeakMap> {
        match direction {
            Direction::IntoUserScript => self.into_user_script,
            Direction::IntoApiScript => self.into_api_script,
        }
    }

    fn remember(self, vm: &Vm, object: Gc<Object>, stand_in: Gc<Object>, direction: Direction) {
        self.cache_of(direction)
            .weak_map_set(vm, Value::from_object(object).as_cell(), Value::from_object(stand_in));
        self.targets
            .weak_map_set(vm, Value::from_object(stand_in).as_cell(), Value::from_object(object));
    }

    /// The value as script of the world that it goes to may see it.
    fn convert(self, vm: &Vm, value: Value, direction: Direction) -> ThrowCompletionOr<Value> {
        let mut conversion = Conversion {
            properties: MAX_PROPERTIES,
            copies: None,
        };
        self.convert_within(vm, value, direction, 0, &mut conversion)
    }

    fn convert_within(
        self,
        vm: &Vm,
        value: Value,
        direction: Direction,
        depth: usize,
        conversion: &mut Conversion,
    ) -> ThrowCompletionOr<Value> {
        if !value.is_object() {
            return Ok(value);
        }
        if let Some(stand_in) = self.cache_of(direction).weak_map_get(value.as_cell()) {
            return Ok(stand_in);
        }
        // NB: What stands for an object of the world that the value goes to is that object again.
        if let Some(target) = self.targets.weak_map_get(value.as_cell()) {
            return Ok(target);
        }
        if let Some(copy) = conversion
            .copies
            .and_then(|copies| copies.weak_map_get(value.as_cell()))
        {
            return Ok(copy);
        }
        let object = value.as_object();
        if object.is::<ProxyObject>() {
            return vm.throw_completion_with_message(
                ErrorKind::TypeError,
                "A Proxy cannot pass between a user script and its API script".to_owned(),
            );
        }
        if let Some(promise) = object.downcast::<Promise>() {
            return Ok(Value::from_object(self.mirror_promise(vm, promise, direction)));
        }
        if object.is_function() {
            let stand_in = match direction {
                Direction::IntoUserScript => self.exported_function(vm, object),
                Direction::IntoApiScript => self.handle(vm, object),
            };
            return Ok(Value::from_object(stand_in));
        }
        let is_array = object.is::<Array>();
        let is_copied = is_array
            || match direction {
                Direction::IntoUserScript => is_plain_object(vm, object)?,
                Direction::IntoApiScript => is_plain_data(vm, object)?,
            };
        if is_copied {
            if depth >= MAX_DEPTH {
                return vm.throw_completion_with_message(
                    ErrorKind::RangeError,
                    "The value nests too deeply to pass between a user script and its API script".to_owned(),
                );
            }
            return self.copy(vm, object, is_array, direction, depth, conversion);
        }
        if let Some(wrapper) = same_platform_object_in_realm(vm, self.realm_of(direction), object) {
            return Ok(Value::from_object(wrapper));
        }
        match direction {
            Direction::IntoApiScript => Ok(Value::from_object(self.handle(vm, object))),
            Direction::IntoUserScript => vm.throw_completion_with_message(
                ErrorKind::TypeError,
                "Only plain objects, arrays and functions can pass from an API script to its user script".to_owned(),
            ),
        }
    }

    /// What the steps give, with what they throw converted for the API script, for the steps of a handle that run
    /// script of the user script, as a getter.
    fn into_api_script<T>(self, vm: &Vm, result: ThrowCompletionOr<T>) -> ThrowCompletionOr<T> {
        result.or_else(|throw| Err(Throw::new(self.convert(vm, throw.value(), Direction::IntoApiScript)?)))
    }

    /// A copy of the plain object or array in the world that it goes to, with its own enumerable data properties.
    fn copy(
        self,
        vm: &Vm,
        object: Gc<Object>,
        is_array: bool,
        direction: Direction,
        depth: usize,
        conversion: &mut Conversion,
    ) -> ThrowCompletionOr<Value> {
        let realm = self.realm_of(direction);
        let copy = if is_array {
            // NB: The length of an array is a data property, and keeps the holes at its end.
            let length = object
                .internal_get_own_property(vm, const { &PropertyKey::from_constant_string("length") })?
                .and_then(|descriptor| descriptor.value)
                .map_or(0.0, Value::as_f64);
            Array::create(vm, realm, length as u64, None)?.upcast::<Object>()
        } else {
            Object::create(vm, realm, Some(realm.object_prototype()))
        };
        conversion
            .copies
            .get_or_insert_with(|| WeakMap::create(vm, realm))
            .weak_map_set(vm, Value::from_object(object).as_cell(), Value::from_object(copy));
        // NB: The object is ordinary, so listing its keys and reading their descriptors runs no script.
        let keys = object.internal_own_property_keys(vm)?;
        for index in 0..keys.len() {
            let key = keys.get(index).expect("the index is in bounds");
            if !key.is_string() {
                continue;
            }
            let Some(remaining) = conversion.properties.checked_sub(1) else {
                return vm.throw_completion_with_message(
                    ErrorKind::RangeError,
                    "The value is too large to pass between a user script and its API script".to_owned(),
                );
            };
            conversion.properties = remaining;
            let key = PropertyKey::from_value(vm, key)?;
            let Some(descriptor) = object.internal_get_own_property(vm, &key)? else {
                continue;
            };
            let Some(value) = descriptor.value.filter(|_| descriptor.enumerable == Some(true)) else {
                continue;
            };
            let value = self.convert_within(vm, value, direction, depth + 1, conversion)?;
            copy.create_data_property(vm, &key, value, None, None)?;
        }
        Ok(Value::from_object(copy))
    }

    /// The function of the user script that stands for a function of the API script.
    fn exported_function(self, vm: &Vm, function: Gc<Object>) -> Gc<Object> {
        let exported = ExportedFunction {
            membrane: self,
            target: function,
        };
        let stand_in = NativeFunction::create(
            vm,
            exported,
            call_exported_function,
            0,
            const { &PropertyKey::from_constant_string("") },
            Some(self.user_script_realm),
            None,
            None,
        )
        .upcast::<Object>();
        self.remember(vm, function, stand_in, Direction::IntoUserScript);
        stand_in
    }

    /// The handle of the API script that stands for an object of the user script.
    fn handle(self, vm: &Vm, object: Gc<Object>) -> Gc<Object> {
        let realm = self.api_script_realm;
        // NB: A Proxy calls and constructs as its target does, so the shadow of a function does too. Neither ever runs:
        //     the traps of the handle call or construct the function of the user script.
        let shadow = if !object.is_function() {
            Object::create(vm, realm, None)
        } else if Value::from_object(object).is_constructor() {
            let constructor = realm.intrinsics().object_constructor(vm).upcast::<FunctionObject>();
            BoundFunction::create(vm, realm, constructor, Value::UNDEFINED, &[], false)
                .ok()
                .flatten()
                .expect("binding %Object% runs no script")
                .0
                .upcast::<Object>()
        } else {
            NativeFunction::create(
                vm,
                self,
                |_: &Vm, _: &Membrane| Ok(Value::UNDEFINED),
                0,
                const { &PropertyKey::from_constant_string("") },
                Some(realm),
                None,
                None,
            )
            .upcast::<Object>()
        };
        self.shadows
            .weak_map_set(vm, Value::from_object(shadow).as_cell(), Value::from_object(object));
        let handle = ProxyObject::create(vm, realm, shadow, self.handler).upcast::<Object>();
        self.remember(vm, object, handle, Direction::IntoApiScript);
        handle
    }

    /// The promise of the world that a promise goes to, which settles as it does.
    fn mirror_promise(self, vm: &Vm, promise: Gc<Promise>, direction: Direction) -> Gc<Object> {
        let mirror = Promise::create(vm, self.realm_of(direction));
        let reaction = |rejects: bool| {
            let captures = PromiseMirror {
                membrane: self,
                mirror,
                direction,
                rejects,
            };
            // NB: The reaction runs in the realm of the mirror, so that what a conversion throws is of that world.
            let function = NativeFunction::create(
                vm,
                captures,
                |vm: &Vm, captures: &PromiseMirror| {
                    settle_mirror(vm, captures);
                    Ok(Value::UNDEFINED)
                },
                1,
                const { &PropertyKey::from_constant_string("") },
                Some(self.realm_of(direction)),
                None,
                None,
            );
            Value::from_object(function.upcast::<Object>())
        };
        promise.perform_then(vm, reaction(false), reaction(true), None);
        let mirror = mirror.upcast::<Object>();
        self.remember(vm, promise.upcast::<Object>(), mirror, direction);
        mirror
    }
}

/// Whether the object is a plain object: one whose prototype is %Object.prototype% of its realm, or null, which only
/// plain objects and objects whose prototype was changed have.
fn is_plain_object(vm: &Vm, object: Gc<Object>) -> ThrowCompletionOr<bool> {
    if !object.has_ordinary_get_prototype_of() || object.is_function() || object.is::<ProxyObject>() {
        return Ok(false);
    }
    // NB: The object has the ordinary [[GetPrototypeOf]], which runs no script.
    Ok(object
        .internal_get_prototype_of(vm)?
        .is_none_or(|prototype| prototype == object.shape().realm().object_prototype()))
}

/// Whether the object is a plain object that holds only data, in own enumerable data properties with string keys, so
/// that its copy has all of it, unlike a namespace such as JSON.
fn is_plain_data(vm: &Vm, object: Gc<Object>) -> ThrowCompletionOr<bool> {
    if !is_plain_object(vm, object)? || object.is::<Array>() {
        return Ok(false);
    }
    // NB: The object is ordinary, so listing its keys and reading their descriptors runs no script.
    let keys = object.internal_own_property_keys(vm)?;
    for index in 0..keys.len() {
        let key = keys.get(index).expect("the index is in bounds");
        if !key.is_string() {
            return Ok(false);
        }
        let key = PropertyKey::from_value(vm, key)?;
        let Some(descriptor) = object.internal_get_own_property(vm, &key)? else {
            continue;
        };
        if descriptor.value.is_none() || descriptor.enumerable != Some(true) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A function of the user script that stands for a function of the API script, its target.
#[derive(Clone, Copy, Trace)]
struct ExportedFunction {
    membrane: Membrane,
    target: Gc<Object>,
}

fn call_exported_function(vm: &Vm, exported: &ExportedFunction) -> ThrowCompletionOr<Value> {
    let ExportedFunction { membrane, target } = *exported;
    let this_value = membrane.convert(vm, vm.this_value(), Direction::IntoApiScript)?;
    let arguments = MarkedVec::with_capacity(vm, vm.argument_count());
    for index in 0..vm.argument_count() {
        arguments.push(membrane.convert(vm, vm.argument(index), Direction::IntoApiScript)?);
    }
    match call(vm, Value::from_object(target), this_value, &arguments.values()) {
        Ok(result) => membrane.convert(vm, result, Direction::IntoUserScript),
        Err(throw) => {
            if throw.value().is_object() {
                return vm.throw_completion_with_message(ErrorKind::Error, UNEXPECTED_ERROR.to_owned());
            }
            Err(throw)
        }
    }
}

/// A reaction to a promise that settles its mirror in the other world.
#[derive(Clone, Copy, Trace)]
struct PromiseMirror {
    membrane: Membrane,
    mirror: Gc<Promise>,
    #[gc(untraced)]
    direction: Direction,
    #[gc(untraced)]
    rejects: bool,
}

fn settle_mirror(vm: &Vm, captures: &PromiseMirror) {
    let PromiseMirror {
        membrane,
        mirror,
        direction,
        rejects,
    } = *captures;
    let value = vm.argument(0);
    // NB: The user script learns nothing of an error of the API script, as from an exported function.
    if direction == Direction::IntoUserScript && rejects && value.is_object() {
        let thrown: ThrowCompletionOr<()> =
            vm.throw_completion_with_message(ErrorKind::Error, UNEXPECTED_ERROR.to_owned());
        if let Err(throw) = thrown {
            mirror.reject(vm, throw.value());
        }
        return;
    }
    match membrane.convert(vm, value, direction) {
        Ok(value) if rejects => mirror.reject(vm, value),
        Ok(value) => mirror.resolve(vm, value),
        Err(throw) => mirror.reject(vm, throw.value()),
    }
}

/// The shadow target that a trap of the handles is given as its first argument, and the object of the user script that
/// it stands for.
fn trap_target(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<(Gc<Object>, Gc<Object>)> {
    let shadow = vm.argument(0);
    match shadow
        .is_object()
        .then(|| membrane.shadows.weak_map_get(shadow.as_cell()))
        .flatten()
    {
        Some(target) => Ok((shadow.as_object(), target.as_object())),
        None => vm.throw_completion_with_message(ErrorKind::TypeError, "Not a handle of a user script".to_owned()),
    }
}

fn trap_key(vm: &Vm) -> ThrowCompletionOr<PropertyKey> {
    PropertyKey::from_value(vm, vm.argument(1))
}

/// The descriptor of a property, converted for the world that it goes to.
fn converted_descriptor(
    vm: &Vm,
    membrane: Membrane,
    descriptor: &PropertyDescriptor,
    direction: Direction,
) -> ThrowCompletionOr<PropertyDescriptor> {
    let function = |function: Option<Option<Gc<FunctionObject>>>| -> ThrowCompletionOr<_> {
        function
            .map(|function| {
                function
                    .map(|function| {
                        let converted =
                            membrane.convert(vm, Value::from_object(function.upcast::<Object>()), direction)?;
                        Ok(converted
                            .as_object()
                            .downcast::<FunctionObject>()
                            .expect("a function stands for a function"))
                    })
                    .transpose()
            })
            .transpose()
    };
    Ok(PropertyDescriptor {
        value: descriptor
            .value
            .map(|value| membrane.convert(vm, value, direction))
            .transpose()?,
        get: function(descriptor.get)?,
        set: function(descriptor.set)?,
        writable: descriptor.writable,
        enumerable: descriptor.enumerable,
        configurable: descriptor.configurable,
        property_offset: None,
    })
}

fn define_on_shadow(
    vm: &Vm,
    shadow: Gc<Object>,
    key: &PropertyKey,
    mut descriptor: PropertyDescriptor,
) -> ThrowCompletionOr<()> {
    descriptor.property_offset = None;
    if !shadow.internal_define_own_property(vm, key, &mut descriptor, None)? {
        return vm.throw_completion_with_message(
            ErrorKind::TypeError,
            "A property of the user script changed in a way that its handle cannot follow".to_owned(),
        );
    }
    Ok(())
}

/// What the API script is told of a property of the object of the user script. A property that is not configurable is
/// defined on the shadow as the API script is told of it, and one that can no longer change is told as it was before.
fn reported_descriptor(
    vm: &Vm,
    membrane: Membrane,
    shadow: Gc<Object>,
    key: &PropertyKey,
    descriptor: &PropertyDescriptor,
) -> ThrowCompletionOr<PropertyDescriptor> {
    if descriptor.configurable != Some(false) {
        return converted_descriptor(vm, membrane, descriptor, Direction::IntoApiScript);
    }
    if let Some(mirrored) = shadow.internal_get_own_property(vm, key)?
        && is_frozen_data(&mirrored)
    {
        return Ok(mirrored);
    }
    let reported = converted_descriptor(vm, membrane, descriptor, Direction::IntoApiScript)?;
    define_on_shadow(vm, shadow, key, reported)?;
    Ok(reported)
}

fn is_frozen_data(descriptor: &PropertyDescriptor) -> bool {
    descriptor.value.is_some() && descriptor.configurable == Some(false) && descriptor.writable == Some(false)
}

/// Makes the shadow non-extensible once the object is, with its prototype and a property for each of its properties, as
/// a Proxy checks what it is told of a non-extensible target against all of the target.
fn follow_extensibility(vm: &Vm, membrane: Membrane, shadow: Gc<Object>, target: Gc<Object>) -> ThrowCompletionOr<()> {
    if !shadow.internal_is_extensible(vm)? || membrane.into_api_script(vm, target.internal_is_extensible(vm))? {
        return Ok(());
    }
    let prototype = membrane.into_api_script(vm, target.internal_get_prototype_of(vm))?;
    let prototype = membrane.convert(
        vm,
        prototype.map_or(Value::NULL, Value::from_object),
        Direction::IntoApiScript,
    )?;
    shadow.internal_set_prototype_of(vm, prototype.is_object().then(|| prototype.as_object()))?;
    // NB: What the shadow has of its own, as the length of a bound function, is configurable.
    let own_keys = shadow.internal_own_property_keys(vm)?;
    for index in 0..own_keys.len() {
        let key = PropertyKey::from_value(vm, own_keys.get(index).expect("the index is in bounds"))?;
        if shadow
            .internal_get_own_property(vm, &key)?
            .is_some_and(|descriptor| descriptor.configurable == Some(true))
        {
            shadow.internal_delete(vm, &key)?;
        }
    }
    let keys = membrane.into_api_script(vm, target.internal_own_property_keys(vm))?;
    for index in 0..keys.len() {
        let key = PropertyKey::from_value(vm, keys.get(index).expect("the index is in bounds"))?;
        let Some(descriptor) = membrane.into_api_script(vm, target.internal_get_own_property(vm, &key))? else {
            continue;
        };
        if descriptor.configurable == Some(false) {
            reported_descriptor(vm, membrane, shadow, &key, &descriptor)?;
            continue;
        }
        // NB: Only the key of a configurable property is checked.
        let placeholder = PropertyDescriptor {
            value: Some(Value::UNDEFINED),
            writable: Some(true),
            enumerable: Some(true),
            configurable: Some(true),
            ..PropertyDescriptor::default()
        };
        define_on_shadow(vm, shadow, &key, placeholder)?;
    }
    shadow.internal_prevent_extensions(vm)?;
    Ok(())
}

fn trap_get_prototype_of(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    follow_extensibility(vm, *membrane, shadow, target)?;
    // NB: A non-extensible object keeps its prototype, which its shadow has.
    if !shadow.internal_is_extensible(vm)? {
        return Ok(shadow
            .internal_get_prototype_of(vm)?
            .map_or(Value::NULL, Value::from_object));
    }
    let prototype = membrane.into_api_script(vm, target.internal_get_prototype_of(vm))?;
    membrane.convert(
        vm,
        prototype.map_or(Value::NULL, Value::from_object),
        Direction::IntoApiScript,
    )
}

fn trap_set_prototype_of(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (_, target) = trap_target(vm, membrane)?;
    let prototype = membrane.convert(vm, vm.argument(1), Direction::IntoUserScript)?;
    let prototype = prototype.is_object().then(|| prototype.as_object());
    let result = membrane.into_api_script(vm, target.internal_set_prototype_of(vm, prototype))?;
    Ok(Value::from_bool(result))
}

fn trap_is_extensible(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    follow_extensibility(vm, *membrane, shadow, target)?;
    Ok(Value::from_bool(shadow.internal_is_extensible(vm)?))
}

fn trap_prevent_extensions(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    let result = membrane.into_api_script(vm, target.internal_prevent_extensions(vm))?;
    follow_extensibility(vm, *membrane, shadow, target)?;
    Ok(Value::from_bool(result))
}

fn trap_get_own_property_descriptor(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    let key = trap_key(vm)?;
    follow_extensibility(vm, *membrane, shadow, target)?;
    let Some(descriptor) = membrane.into_api_script(vm, target.internal_get_own_property(vm, &key))? else {
        // NB: A configurable property that the shadow of a non-extensible object has may be gone since.
        shadow.internal_delete(vm, &key)?;
        return Ok(Value::UNDEFINED);
    };
    let descriptor = reported_descriptor(vm, *membrane, shadow, &key, &descriptor)?;
    Ok(from_property_descriptor(vm, &Some(descriptor)))
}

fn trap_define_property(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    let key = trap_key(vm)?;
    let given = to_property_descriptor(vm, vm.argument(2))?;
    let mut descriptor = converted_descriptor(vm, *membrane, &given, Direction::IntoUserScript)?;
    let result = target.internal_define_own_property(vm, &key, &mut descriptor, None);
    if !membrane.into_api_script(vm, result)? {
        return Ok(Value::FALSE);
    }
    follow_extensibility(vm, *membrane, shadow, target)?;
    let defined = membrane.into_api_script(vm, target.internal_get_own_property(vm, &key))?;
    if let Some(defined) = defined
        && defined.configurable == Some(false)
    {
        let mut reported = converted_descriptor(vm, *membrane, &defined, Direction::IntoApiScript)?;
        // NB: A property that can no longer change has the value that the API script gave, as far as it is told.
        if is_frozen_data(&defined) && given.value.is_some() {
            reported.value = given.value;
        }
        define_on_shadow(vm, shadow, &key, reported)?;
    }
    Ok(Value::TRUE)
}

fn trap_has(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    let key = trap_key(vm)?;
    let result = membrane.into_api_script(vm, target.internal_has_property(vm, &key))?;
    if !result {
        shadow.internal_delete(vm, &key)?;
    }
    Ok(Value::from_bool(result))
}

fn trap_get(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    let key = trap_key(vm)?;
    // NB: A property that can no longer change reads as the API script was told of it.
    if let Some(mirrored) = shadow.internal_get_own_property(vm, &key)?
        && is_frozen_data(&mirrored)
        && let Some(value) = mirrored.value
    {
        return Ok(value);
    }
    let value = target.internal_get(
        vm,
        &key,
        Value::from_object(target),
        None,
        PropertyLookupPhase::OwnProperty,
    );
    let value = membrane.into_api_script(vm, value)?;
    membrane.convert(vm, value, Direction::IntoApiScript)
}

fn trap_set(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (_, target) = trap_target(vm, membrane)?;
    let key = trap_key(vm)?;
    let value = membrane.convert(vm, vm.argument(2), Direction::IntoUserScript)?;
    let result = target.internal_set(
        vm,
        &key,
        value,
        Value::from_object(target),
        None,
        PropertyLookupPhase::OwnProperty,
    );
    Ok(Value::from_bool(membrane.into_api_script(vm, result)?.succeeded()))
}

fn trap_delete_property(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    let key = trap_key(vm)?;
    let result = membrane.into_api_script(vm, target.internal_delete(vm, &key))?;
    if result {
        shadow.internal_delete(vm, &key)?;
    }
    Ok(Value::from_bool(result))
}

fn trap_own_keys(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (shadow, target) = trap_target(vm, membrane)?;
    follow_extensibility(vm, *membrane, shadow, target)?;
    let keys = membrane.into_api_script(vm, target.internal_own_property_keys(vm))?;
    // NB: The keys of a non-extensible object are those of its shadow, less those of configurable properties gone since.
    if !shadow.internal_is_extensible(vm)? {
        let own_keys = shadow.internal_own_property_keys(vm)?;
        for index in 0..own_keys.len() {
            let key = PropertyKey::from_value(vm, own_keys.get(index).expect("the index is in bounds"))?;
            if membrane
                .into_api_script(vm, target.internal_get_own_property(vm, &key))?
                .is_none()
            {
                shadow.internal_delete(vm, &key)?;
            }
        }
    }
    Ok(Value::from_object(
        Array::create_from_list(vm, membrane.api_script_realm, &keys).upcast::<Object>(),
    ))
}

/// The arguments of a call through a handle, from the array that the trap is given, converted for the user script.
fn converted_arguments(vm: &Vm, membrane: Membrane, arguments: Value) -> ThrowCompletionOr<MarkedVec<'_, Value>> {
    let given = create_list_from_array_like(vm, arguments, None)?;
    let converted = MarkedVec::with_capacity(vm, given.len());
    for value in given.values().iter() {
        converted.push(membrane.convert(vm, *value, Direction::IntoUserScript)?);
    }
    Ok(converted)
}

fn trap_apply(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (_, target) = trap_target(vm, membrane)?;
    let this_value = membrane.convert(vm, vm.argument(1), Direction::IntoUserScript)?;
    let arguments = converted_arguments(vm, *membrane, vm.argument(2))?;
    let result = call(vm, Value::from_object(target), this_value, &arguments.values());
    let result = membrane.into_api_script(vm, result)?;
    membrane.convert(vm, result, Direction::IntoApiScript)
}

fn trap_construct(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let (_, target) = trap_target(vm, membrane)?;
    // NB: Only the shadow of a constructor constructs.
    let target = target
        .downcast::<FunctionObject>()
        .expect("a handle that constructs stands for a function");
    let arguments = converted_arguments(vm, *membrane, vm.argument(1))?;
    let new_target = membrane.convert(vm, vm.argument(2), Direction::IntoUserScript)?;
    let new_target = new_target
        .is_object()
        .then(|| new_target.as_object().downcast::<FunctionObject>())
        .flatten()
        .filter(|new_target| Value::from_object(new_target.upcast::<Object>()).is_constructor());
    let result = construct(vm, target, &arguments.values(), new_target);
    let result = membrane.into_api_script(vm, result)?;
    membrane.convert(vm, Value::from_object(result), Direction::IntoApiScript)
}

type Trap = fn(&Vm, &Membrane) -> ThrowCompletionOr<Value>;

#[derive(Clone, Copy, Trace)]
struct TrapOfHandles {
    membrane: Membrane,
    #[gc(untraced)]
    trap: Trap,
}

const TRAPS: [(&str, Trap); 13] = [
    ("getPrototypeOf", trap_get_prototype_of),
    ("setPrototypeOf", trap_set_prototype_of),
    ("isExtensible", trap_is_extensible),
    ("preventExtensions", trap_prevent_extensions),
    ("getOwnPropertyDescriptor", trap_get_own_property_descriptor),
    ("defineProperty", trap_define_property),
    ("has", trap_has),
    ("get", trap_get),
    ("set", trap_set),
    ("deleteProperty", trap_delete_property),
    ("ownKeys", trap_own_keys),
    ("apply", trap_apply),
    ("construct", trap_construct),
];

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy/UserScript/defineGlobals
fn define_globals(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let source = vm.argument(0);
    if !source.is_object() || !is_plain_object(vm, source.as_object())? {
        return vm.throw_completion_with_message(
            ErrorKind::Error,
            "Invalid sourceObject type, plain object expected.".to_owned(),
        );
    }
    let globals = membrane.convert(vm, source, Direction::IntoUserScript)?.as_object();
    let global = membrane.user_script_realm.global_environment().global_this_value();
    let keys = globals.internal_own_property_keys(vm)?;
    for index in 0..keys.len() {
        let key = PropertyKey::from_value(vm, keys.get(index).expect("the index is in bounds"))?;
        let value = globals.get(vm, &key)?;
        let mut descriptor = PropertyDescriptor {
            value: Some(value),
            writable: Some(true),
            enumerable: Some(true),
            configurable: Some(true),
            ..PropertyDescriptor::default()
        };
        global.internal_define_own_property(vm, &key, &mut descriptor, None)?;
    }
    Ok(Value::UNDEFINED)
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy/UserScript/export
// NB: The value that a function exported to the user script returns is converted as it returns, so export() checks
//     that the value can pass, and gives it back as it is.
fn export(vm: &Vm, membrane: &Membrane) -> ThrowCompletionOr<Value> {
    let value = vm.argument(0);
    membrane.convert(vm, value, Direction::IntoUserScript)?;
    Ok(value)
}

/// A function of the realm of the API script that does the steps for the user script.
fn native_function(
    vm: &Vm,
    realm: Gc<Realm>,
    membrane: Membrane,
    behaviour: impl Fn(&Vm, &Membrane) -> ThrowCompletionOr<Value> + 'static,
    name: &str,
) -> Value {
    let function = NativeFunction::create(
        vm,
        membrane,
        behaviour,
        1,
        &PropertyKey::from_utf8(name),
        Some(realm),
        None,
        None,
    );
    Value::from_object(function.upcast::<Object>())
}

/// Calls the handler of the API of the content scripts of an extension with what a user script whose realm and
/// metadata are given has for userScripts.onBeforeScript: the kind "userScript", 0, the metadata, which the caller gives
/// up, null, and then the handle of its global and the functions defineGlobals() and export() for it.
///
/// # Safety
///
/// `handler` must be a live WebIDL::CallbackType of a callback function, and `user_script_realm` a live realm.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_call_handler_before_user_script(
    handler: NonNull<c_void>,
    user_script_realm: NonNull<c_void>,
    metadata_json: usize,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller gives the string up.
    let metadata_json = unsafe { Utf16String::from_raw_owned(metadata_json) };
    // SAFETY: The caller passes a live callback function.
    let callback = unsafe { CallbackFunction::from_raw(handler.as_ptr()) };
    let realm = callback.callback_realm();
    // SAFETY: The caller passes a live realm.
    let user_script_realm: Gc<Realm> = unsafe { Gc::from_non_null(user_script_realm.cast()) };
    let membrane = Membrane {
        api_script_realm: realm,
        user_script_realm,
        into_user_script: WeakMap::create(vm, realm),
        into_api_script: WeakMap::create(vm, realm),
        targets: WeakMap::create(vm, realm),
        shadows: WeakMap::create(vm, realm),
        handler: Object::create(vm, realm, None),
    };
    for (name, trap) in TRAPS {
        let captures = TrapOfHandles { membrane, trap };
        let function = NativeFunction::create(
            vm,
            captures,
            |vm: &Vm, captures: &TrapOfHandles| (captures.trap)(vm, &captures.membrane),
            1,
            &PropertyKey::from_utf8(name),
            Some(realm),
            None,
            None,
        );
        let function = Value::from_object(function.upcast::<Object>());
        membrane
            .handler
            .create_data_property(vm, &PropertyKey::from_utf8(name), function, None, None)
            .expect("an ordinary object that no script sees takes a property");
    }
    let global = user_script_realm.global_environment().global_this_value();
    let handle = membrane.handle(vm, global);
    // NB: The global object of the user script is its WindowProxy to the API script too.
    membrane.into_api_script.weak_map_set(
        vm,
        Value::from_object(user_script_realm.global_object()).as_cell(),
        Value::from_object(handle),
    );
    let arguments = [
        Value::from_string(PrimitiveString::create(vm, Utf16String::from_utf8("userScript"))),
        Value::from_f64(0.0),
        Value::from_string(PrimitiveString::create(vm, metadata_json)),
        Value::NULL,
        Value::from_object(handle),
        native_function(vm, realm, membrane, define_globals, "defineGlobals"),
        native_function(vm, realm, membrane, export, "export"),
    ];
    callback.invoke_and_report(vm, (), &arguments[..]);
}
