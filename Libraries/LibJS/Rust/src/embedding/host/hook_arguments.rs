/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The arguments and results of the hooks of a host class table, for an embedder written in Rust whose hooks work on
//! the runtime's own types, as LibJS/HostClassBuilder.h converts them for a C++ embedder.

use crate::embedding::object::{
    get_cache_metadata_from_abi, lookup_phase_from_abi, property_descriptor_from_abi, property_descriptor_to_abi,
    set_cache_metadata_from_abi,
};
use crate::layout::host_class::{
    JSGetCacheMetadata, JSPropertyDescriptor, JSPropertyKey, JSSetCacheMetadata, JSValueSink,
};
use crate::layout::value::Value;
use crate::runtime::object::{CacheableGetPropertyMetadata, CacheableSetPropertyMetadata, PropertyLookupPhase};
use crate::runtime::property_descriptor::PropertyDescriptor;
use crate::runtime::property_key::PropertyKey;

/// The key that the runtime lends a hook, for the duration of the call.
///
/// # Safety
///
/// `key` must be a key that the runtime passed to the hook that is running.
#[inline(always)]
pub unsafe fn property_key_lent_to_hook(key: &JSPropertyKey) -> &PropertyKey {
    // SAFETY: A property key and its C form are the same word, and the caller passes a key the runtime lent.
    unsafe { crate::embedding::abi_types::property_key_from_abi(key) }
}

/// The inline cache metadata of a [[Get]] that the runtime passes a hook, to pass on to the engine.
///
/// # Safety
///
/// `metadata` must be what the runtime passed to the [[Get]] hook that is running.
#[inline(always)]
pub unsafe fn get_cache_metadata_lent_to_hook<'metadata>(
    metadata: *mut JSGetCacheMetadata,
) -> Option<&'metadata mut CacheableGetPropertyMetadata> {
    // SAFETY: The caller passes the metadata that the runtime passed to the [[Get]] hook that is running.
    unsafe { get_cache_metadata_from_abi(metadata) }
}

/// The inline cache metadata of a [[Set]] that the runtime passes a hook, to pass on to the engine.
///
/// # Safety
///
/// `metadata` must be what the runtime passed to the [[Set]] hook that is running.
#[inline(always)]
pub unsafe fn set_cache_metadata_lent_to_hook<'metadata>(
    metadata: *mut JSSetCacheMetadata,
) -> Option<&'metadata mut CacheableSetPropertyMetadata> {
    // SAFETY: The caller passes the metadata that the runtime passed to the [[Set]] hook that is running.
    unsafe { set_cache_metadata_from_abi(metadata) }
}

/// The phase of the lookup that the runtime passes a [[Get]] or [[Set]] hook.
#[inline(always)]
pub fn lookup_phase_lent_to_hook(phase: u8) -> PropertyLookupPhase {
    lookup_phase_from_abi(phase)
}

/// The descriptor that a [[GetOwnProperty]] hook writes to its out parameter, or that a [[DefineOwnProperty]] hook
/// writes back.
pub fn property_descriptor_for_hook(descriptor: Option<&PropertyDescriptor>) -> JSPropertyDescriptor {
    property_descriptor_to_abi(descriptor)
}

/// The descriptor that the runtime passes a [[DefineOwnProperty]] hook, if it is present.
///
/// # Safety
///
/// `descriptor` must be a descriptor that the runtime passed to the hook that is running.
pub unsafe fn property_descriptor_lent_to_hook(descriptor: &JSPropertyDescriptor) -> Option<PropertyDescriptor> {
    // SAFETY: The getter and setter of a descriptor the runtime passes are null or live functions.
    unsafe { property_descriptor_from_abi(descriptor) }
}

/// Appends a key to the sink that the runtime passes an [[OwnPropertyKeys]] hook.
///
/// # Safety
///
/// `sink` must be the sink that the runtime passed to the hook that is running.
pub unsafe fn append_to_sink_of_hook(sink: *mut JSValueSink, key: Value) {
    // SAFETY: The caller passes the runtime's sink, which has an append function and roots what it is given.
    unsafe {
        let sink = &*sink;
        (sink.append.expect("the runtime's sink has an append function"))(sink.context, key.0);
    }
}
