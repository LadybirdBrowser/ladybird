/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HostGetImportMetaProperties, https://html.spec.whatwg.org/multipage/webappapis.html#hostgetimportmetaproperties,
//! and HostGetSupportedImportAttributes,
//! https://html.spec.whatwg.org/multipage/webappapis.html#hostgetsupportedimportassertions, which the VM of every agent
//! calls. Module scripts and resolving a module specifier, with the import map that it consults, stay in LibWeb's C++
//! code.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{
    ErrorKind, Gc, MarkedVec, Module, NativeFunction, Object, PrimitiveString, PropertyKey, SourceTextModule,
    ThrowCompletionOr, Value, Vm,
};

use crate::bindings::cpp_cell::CppCell;

unsafe extern "C" {
    /// The base URL of the HTML::Script, a JavaScript module script, serialized, as an AK::Utf16String that the caller
    /// owns.
    fn web_html_module_script_base_url(script: *mut c_void) -> usize;

    /// Resolves a module specifier given the HTML::Script and the specifier, an AK::Utf16String that the caller lends.
    /// Writes the serialization of the URL, or the message of the TypeError to throw if it returns false, as an
    /// AK::Utf16String that the caller owns.
    pub(crate) fn web_html_resolve_module_specifier(script: *mut c_void, specifier: usize, result: *mut usize) -> bool;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#hostgetimportmetaproperties
pub(crate) fn host_get_import_meta_properties(
    vm: &Vm,
    module_record: Gc<SourceTextModule>,
) -> MarkedVec<'_, (PropertyKey, Value)> {
    let module_record = module_record.upcast::<Module>();
    let realm = module_record.realm();

    // 1. Let moduleScript be moduleRecord.[[HostDefined]].
    let module_script = module_record
        .host_defined()
        .expect("LibWeb creates every module record with its script as [[HostDefined]]");
    // SAFETY: The [[HostDefined]] of a module record that LibWeb creates is its live HTML::Script.
    let module_script = unsafe { CppCell::from_raw(module_script.as_ptr()) };

    // 2. Assert: moduleScript's base URL is not null, as moduleScript is a JavaScript module script.
    // 3. Let urlString be moduleScript's base URL, serialized.
    // SAFETY: The script is live, and LibWeb returns a string that it gives up.
    let url_string = unsafe { Utf16String::from_raw_owned(web_html_module_script_base_url(module_script.as_ptr())) };

    // 4. Let steps be the following steps, given the argument specifier:
    // 5. Let resolveFunction be ! CreateBuiltinFunction(steps, 1, "resolve", « »).
    let resolve_function = NativeFunction::create(
        vm,
        module_script,
        resolve_steps,
        1,
        &PropertyKey::from_utf8("resolve"),
        Some(realm),
        None,
        None,
    );

    // 6. Return « Record { [[Key]]: "url", [[Value]]: urlString }, Record { [[Key]]: "resolve", [[Value]]:
    //    resolveFunction } ».
    let meta = MarkedVec::new(vm);
    meta.push((
        PropertyKey::from_utf8("url"),
        Value::from_string(PrimitiveString::create(vm, url_string)),
    ));
    meta.push((
        PropertyKey::from_utf8("resolve"),
        Value::from_object(resolve_function.upcast::<Object>()),
    ));
    meta
}

/// The steps of the resolve function of import.meta, given the argument specifier, with the module script whose
/// module record's import.meta it is.
/// https://html.spec.whatwg.org/multipage/webappapis.html#hostgetimportmetaproperties
fn resolve_steps(vm: &Vm, module_script: &CppCell) -> ThrowCompletionOr<Value> {
    let specifier = vm.argument(0);

    // 1. Set specifier to ? ToString(specifier).
    let specifier = specifier.to_utf16_string(vm)?;

    // 2. Let url be the result of resolving a module specifier given moduleScript and specifier.
    let mut result = 0;
    // SAFETY: The script is live, as the function keeps it, the specifier is lent for the call, and the out parameter
    //         outlives it.
    let resolved =
        unsafe { web_html_resolve_module_specifier(module_script.as_ptr(), specifier.raw_identity(), &raw mut result) };
    // SAFETY: LibWeb writes a string that it gives up.
    let result = unsafe { Utf16String::from_raw_owned(result) };
    if !resolved {
        return vm.throw_completion_with_utf16_message(ErrorKind::TypeError, result);
    }

    // 3. Return the serialization of url.
    Ok(Value::from_string(PrimitiveString::create(vm, result)))
}

// https://html.spec.whatwg.org/multipage/webappapis.html#hostgetsupportedimportassertions
pub(crate) fn host_get_supported_import_attributes(_: &Vm) -> Vec<Utf16String> {
    // 1. Return « "type" ».
    vec![Utf16String::from_utf8("type")]
}
