/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The services of LibWeb's C++ bindings that the Rust bindings use, which Bindings/RustBindingsServices.cpp defines.

use core::ffi::c_void;

unsafe extern "C" {
    /// Whether the settings object exposes the [Experimental] member with the name, which is ASCII.
    pub(crate) fn web_bindings_settings_object_exposes_experimental_member(
        settings_object: *mut c_void,
        name: ak::Span<'_, u8>,
    ) -> bool;

    /// Whether a "require-trusted-types-for" Content Security Policy directive was ever made in this process.
    pub(crate) fn web_bindings_a_require_trusted_types_for_directive_was_made() -> bool;

    /// The relevant settings object of the node document of the node, an HTML::EnvironmentSettingsObject.
    pub(crate) fn web_bindings_relevant_settings_object_of_node_document(node: *mut c_void) -> *mut c_void;
}
