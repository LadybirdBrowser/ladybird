/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reading and validating JSHostClass tables, and the completions their hooks return.
//!
//! A table is static constant data with exactly one definition, which lives as long as the process, so the runtime
//! keeps `&'static` references to tables and their hook structs, and identifies a class by the address of its table.

use crate::embedding::abi_types::{completion_from_abi, optional_cell_from_abi};
use crate::interpreter::vm::Vm;
use crate::jit::dependencies::note_htmldda_object;
use crate::layout::cell::Gc;
use crate::layout::host_class::{
    JS_HOST_CLASS_ARRAY, JS_HOST_CLASS_FUNCTION, JS_HOST_CLASS_HAS_CONSTRUCTOR, JS_HOST_CLASS_IMMUTABLE_PROTOTYPE,
    JS_HOST_CLASS_IS_GLOBAL_OBJECT, JS_HOST_CLASS_IS_HTMLDDA, JS_HOST_CLASS_IS_PLATFORM_OBJECT,
    JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS, JS_HOST_CLASS_MODULE,
    JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS, JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE,
    JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
    JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH, JS_HOST_CLASS_OBJECT,
    JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY, JS_PROPERTY_LOOKUP_PHASE_OWN_PROPERTY,
    JS_PROPERTY_LOOKUP_PHASE_PROTOTYPE_CHAIN, JSCompletion, JSGetCacheMetadata, JSHostArrayHooks, JSHostClass,
    JSHostFunctionHooks, JSHostModuleHooks, JSHostObjectHooks, JSObject, JSSetCacheMetadata,
};
use crate::layout::object::{Object, object_flag};
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::object::{
    CacheableGetPropertyMetadata, CacheableSetPropertyMetadata, PropertyLookupPhase, SetResult,
};

/// The engine flags that every kind of host object copies into the objects of its class.
const FLAGS_COPIED_INTO_OBJECTS: u32 = JS_HOST_CLASS_IS_PLATFORM_OBJECT
    | JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY
    | JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS
    | JS_HOST_CLASS_IS_HTMLDDA
    | JS_HOST_CLASS_IS_GLOBAL_OBJECT;

const FLAGS_OF_HOST_OBJECTS_ONLY: u32 = JS_HOST_CLASS_IMMUTABLE_PROTOTYPE
    | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE
    | JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE
    | JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS
    | JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH;

static HOST_OBJECT_HOOKS_THAT_ARE_ALL_ORDINARY: JSHostObjectHooks = JSHostObjectHooks {
    get_prototype_of: None,
    set_prototype_of: None,
    is_extensible: None,
    prevent_extensions: None,
    get_own_property: None,
    define_own_property: None,
    has_property: None,
    get: None,
    set: None,
    delete_property: None,
    own_property_keys: None,
    is_cacheable_for_inherited_property: None,
    error_data: None,
    get_indexed_value: None,
    has_own_index: None,
    index_of_object: None,
    preserve_identity: None,
};

static HOST_ARRAY_HOOKS_THAT_ARE_ALL_ORDINARY: JSHostArrayHooks = JSHostArrayHooks {
    prevent_extensions: None,
    define_own_property: None,
    set: None,
    delete_property: None,
};

/// # Safety
///
/// `table` must point to a JSHostClass that lives as long as the process, as LibJS/HostObjectABI.h requires of every
/// table, along with its name, parent and hooks.
pub unsafe fn host_class_from_abi(table: *const JSHostClass) -> &'static JSHostClass {
    // SAFETY: The caller passes a table that lives as long as the process.
    unsafe { table.as_ref() }.expect("the embedder passes a host class")
}

// SAFETY: A class and its hooks are constant data that lives as long as the process, which no thread writes.
unsafe impl Sync for JSHostClass {}
// SAFETY: As for the class.
unsafe impl Sync for JSHostObjectHooks {}
// SAFETY: As for the class.
unsafe impl Sync for JSHostFunctionHooks {}
// SAFETY: As for the class.
unsafe impl Sync for JSHostModuleHooks {}

impl JSHostClass {
    /// A class of the kind, for an embedder written in Rust, as JS::make_host_class() makes one for C++. `hooks` is the
    /// hook struct of the kind, which must live as long as the process.
    pub const fn new(
        kind: u8,
        name: &'static str,
        parent: Option<&'static JSHostClass>,
        hooks: *const core::ffi::c_void,
        flags: u32,
    ) -> Self {
        Self {
            kind,
            flags,
            name: name.as_ptr().cast(),
            name_length: name.len(),
            parent: match parent {
                Some(parent) => parent,
                None => core::ptr::null(),
            },
            hooks,
            user_data: core::ptr::null(),
        }
    }

    /// The address that identifies the class.
    pub fn identity(&'static self) -> usize {
        core::ptr::from_ref(self).addr()
    }

    pub fn has_flag(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    pub fn class_name(&'static self) -> &'static str {
        if self.name_length == 0 {
            return "";
        }
        assert!(!self.name.is_null(), "a host class with a name points to it");
        // SAFETY: The name of a table is static data of the given length, like the table itself.
        let name = unsafe { ak::slice_from_raw_parts(self.name.cast::<u8>(), self.name_length) };
        core::str::from_utf8(name).expect("the name of a host class is UTF-8")
    }

    pub fn parent_class(&'static self) -> Option<&'static JSHostClass> {
        // SAFETY: The parent of a table is a table, which lives as long as the process.
        unsafe { self.parent.as_ref() }
    }

    /// Whether the class is `ancestor` or derives from it through JSHostClass::parent, as is_host_instance_of() asks.
    pub fn is_or_derives_from(&'static self, ancestor: &'static JSHostClass) -> bool {
        let mut class = Some(self);
        while let Some(current) = class {
            if core::ptr::eq(current, ancestor) {
                return true;
            }
            class = current.parent_class();
        }
        false
    }

    /// The hooks of a class of kind JS_HOST_CLASS_OBJECT. A table without a hook struct has only ordinary ones.
    pub fn host_object_hooks(&'static self) -> &'static JSHostObjectHooks {
        debug_assert!(self.kind == JS_HOST_CLASS_OBJECT);
        // SAFETY: The hooks of a table of this kind are a JSHostObjectHooks, which lives as long as the table.
        unsafe { self.hooks.cast::<JSHostObjectHooks>().as_ref() }.unwrap_or(&HOST_OBJECT_HOOKS_THAT_ARE_ALL_ORDINARY)
    }

    /// The hooks of a class of kind JS_HOST_CLASS_FUNCTION, which always has them.
    pub fn host_function_hooks(&'static self) -> &'static JSHostFunctionHooks {
        debug_assert!(self.kind == JS_HOST_CLASS_FUNCTION);
        // SAFETY: The hooks of a table of this kind are a JSHostFunctionHooks, which lives as long as the table.
        unsafe { self.hooks.cast::<JSHostFunctionHooks>().as_ref() }.expect("a host function class has hooks")
    }

    /// The hooks of a class of kind JS_HOST_CLASS_ARRAY. A table without a hook struct has only those of an Array.
    pub fn host_array_hooks(&'static self) -> &'static JSHostArrayHooks {
        debug_assert!(self.kind == JS_HOST_CLASS_ARRAY);
        // SAFETY: The hooks of a table of this kind are a JSHostArrayHooks, which lives as long as the table.
        unsafe { self.hooks.cast::<JSHostArrayHooks>().as_ref() }.unwrap_or(&HOST_ARRAY_HOOKS_THAT_ARE_ALL_ORDINARY)
    }

    /// Checks what LibJS/HostObjectABI.h requires of a table of `kind`, which the engine then relies on: its kind,
    /// flags that apply to the kind, and the hooks the kind cannot do without.
    pub fn validate(&'static self, kind: u8) {
        assert!(
            self.kind == kind,
            "the host class {} is of kind {}, not {kind}",
            self.class_name(),
            self.kind
        );
        let flags_of_the_kind = match kind {
            JS_HOST_CLASS_OBJECT => FLAGS_COPIED_INTO_OBJECTS | FLAGS_OF_HOST_OBJECTS_ONLY,
            JS_HOST_CLASS_FUNCTION => FLAGS_COPIED_INTO_OBJECTS | JS_HOST_CLASS_HAS_CONSTRUCTOR,
            JS_HOST_CLASS_ARRAY => FLAGS_COPIED_INTO_OBJECTS,
            JS_HOST_CLASS_MODULE => 0,
            kind => panic!("{kind} is not a kind of host class"),
        };
        assert!(
            self.flags & !flags_of_the_kind == 0,
            "the host class {} has flags {:#x} that its kind does not have",
            self.class_name(),
            self.flags
        );
        if kind == JS_HOST_CLASS_OBJECT {
            assert!(
                self.host_object_hooks().preserve_identity.is_none() || self.has_flag(JS_HOST_CLASS_IS_PLATFORM_OBJECT),
                "the host class {} has a preserve_identity hook, but is not for platform objects",
                self.class_name()
            );
        }
        if kind == JS_HOST_CLASS_FUNCTION {
            let hooks = self.host_function_hooks();
            assert!(hooks.call.is_some(), "a host function class has a call hook");
            assert!(
                !self.has_flag(JS_HOST_CLASS_HAS_CONSTRUCTOR) || hooks.construct.is_some(),
                "a host function class with a constructor has a construct hook"
            );
        }
    }
}

/// The flags of a host class that the engine keeps in every object of the class, as object flags.
pub fn object_flags_of_host_class(table: &JSHostClass) -> u16 {
    [
        (JS_HOST_CLASS_IS_PLATFORM_OBJECT, object_flag::IS_PLATFORM_OBJECT),
        (
            JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY,
            object_flag::REQUIRES_SLOW_ADD_OWN_PROPERTY,
        ),
        (
            JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS,
            object_flag::MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS,
        ),
        (
            JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
            object_flag::HAS_PROPERTIES_BEYOND_SHAPE,
        ),
        (JS_HOST_CLASS_IS_HTMLDDA, object_flag::IS_HTMLDDA),
        (JS_HOST_CLASS_IS_GLOBAL_OBJECT, object_flag::IS_GLOBAL_OBJECT),
    ]
    .into_iter()
    .filter(|&(class_flag, _)| table.has_flag(class_flag))
    .fold(0, |flags, (_, object_flag)| flags | object_flag)
}

/// Gives a new host object `flags`, the object flags of its class.
#[inline]
pub fn add_host_class_flags_to_object(vm: &Vm, flags: u16, object: &Object) {
    object.flags.set(object.flags.get() | flags);
    if flags & object_flag::IS_HTMLDDA != 0 {
        note_htmldda_object(vm);
    }
}

/// The inline cache metadata of a [[Get]], which a hook receives untouched, to pass on to the engine.
pub fn get_cache_metadata_into_abi(metadata: Option<&mut CacheableGetPropertyMetadata>) -> *mut JSGetCacheMetadata {
    metadata.map_or(core::ptr::null_mut(), |metadata| core::ptr::from_mut(metadata).cast())
}

/// The inline cache metadata of a [[Set]], which a hook receives untouched, to pass on to the engine.
pub fn set_cache_metadata_into_abi(metadata: Option<&mut CacheableSetPropertyMetadata>) -> *mut JSSetCacheMetadata {
    metadata.map_or(core::ptr::null_mut(), |metadata| core::ptr::from_mut(metadata).cast())
}

pub fn lookup_phase_into_abi(phase: PropertyLookupPhase) -> u8 {
    match phase {
        PropertyLookupPhase::OwnProperty => JS_PROPERTY_LOOKUP_PHASE_OWN_PROPERTY,
        PropertyLookupPhase::PrototypeChain => JS_PROPERTY_LOOKUP_PHASE_PROTOTYPE_CHAIN,
    }
}

/// The object a hook receives, which the runtime lends it for the duration of the call.
pub fn lend_object_to_hook(object: &Object) -> *mut JSObject {
    core::ptr::from_ref(object).cast_mut().cast()
}

/// The completion of a hook whose normal completion has no result.
pub fn completion_without_result_from_hook(completion: JSCompletion) -> ThrowCompletionOr<()> {
    completion_from_abi(completion).map(|_| ())
}

/// The completion of a hook whose normal completion carries a bool, as 0 or 1.
pub fn bool_completion_from_hook(completion: JSCompletion) -> ThrowCompletionOr<bool> {
    completion_from_abi(completion).map(|payload| payload.0 != 0)
}

/// The completion of a [[Set]] hook, whose normal completion carries a SetResult.
pub fn set_result_completion_from_hook(completion: JSCompletion) -> ThrowCompletionOr<SetResult> {
    completion_from_abi(completion).map(|payload| {
        [
            SetResult::Refused,
            SetResult::Succeeded,
            SetResult::RefusedByProxyTrap,
            SetResult::RefusedForGetterOnlyProperty,
            SetResult::RefusedForNonExtensibleObject,
            SetResult::RefusedForReadOnlyProperty,
        ]
        .into_iter()
        .find(|result| *result as u64 == payload.0)
        .expect("a [[Set]] hook returns a SetResult")
    })
}

/// The completion of a hook whose normal completion carries an object or null.
///
/// # Safety
///
/// A normal completion must carry null or the address of a live object.
pub unsafe fn optional_object_completion_from_hook(completion: JSCompletion) -> ThrowCompletionOr<Option<Gc<Object>>> {
    completion_from_abi(completion).map(|payload| {
        let object = core::ptr::with_exposed_provenance_mut::<JSObject>(payload.0 as usize);
        // SAFETY: The caller guarantees that the payload is null or the address of a live object.
        unsafe { optional_cell_from_abi(object) }
    })
}

/// The completion of a hook whose normal completion carries an object.
///
/// # Safety
///
/// A normal completion must carry the address of a live object.
pub unsafe fn object_completion_from_hook(completion: JSCompletion) -> ThrowCompletionOr<Gc<Object>> {
    // SAFETY: The caller guarantees that the payload is the address of a live object.
    unsafe { optional_object_completion_from_hook(completion) }
        .map(|object| object.expect("the hook completes with an object"))
}
