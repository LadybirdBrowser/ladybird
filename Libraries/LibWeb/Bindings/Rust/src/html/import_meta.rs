/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HostGetImportMetaProperties, https://html.spec.whatwg.org/multipage/webappapis.html#hostgetimportmetaproperties,
//! and HostGetSupportedImportAttributes,
//! https://html.spec.whatwg.org/multipage/webappapis.html#hostgetsupportedimportassertions, which the VM of every agent
//! calls.

use ak::Utf16String;
use libjs_rust::api::{
    ErrorKind, Gc, MarkedVec, Module, NativeClosure, NativeFunction, Object, PropertyKey, SourceTextModule,
    ThrowCompletionOr, Trace, Utf16View, Value, Vm,
};

use crate::bindings::cpp_cell::CppCell;
use crate::html::fetching::{base_url_of_script, resolve_a_module_specifier};
use crate::html::scripts::javascript_state_of;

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
    let base_url = base_url_of_script(module_script.non_null()).expect("a JavaScript module script has a base URL");
    let url_string = Utf16String::from_utf8(base_url.as_str());

    // 4. Let steps be the following steps, given the argument specifier:
    // 5. Let resolveFunction be ! CreateBuiltinFunction(steps, 1, "resolve", « »).
    let resolve_function = NativeFunction::create_closure(
        vm,
        ResolveModuleSpecifier { module_script },
        1,
        const { &PropertyKey::from_constant_string("resolve") },
        Some(realm),
        None,
    );

    // 6. Return « Record { [[Key]]: "url", [[Value]]: urlString }, Record { [[Key]]: "resolve", [[Value]]:
    //    resolveFunction } ».
    let meta = MarkedVec::new(vm);
    meta.push((
        const { PropertyKey::from_constant_string("url") },
        Value::from_utf16_string(vm, url_string),
    ));
    meta.push((
        const { PropertyKey::from_constant_string("resolve") },
        Value::from_object(resolve_function.upcast::<Object>()),
    ));
    meta
}

/// The resolve function of the import.meta of the module record of the module script.
#[derive(Trace)]
struct ResolveModuleSpecifier {
    module_script: CppCell,
}

impl NativeClosure for ResolveModuleSpecifier {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        resolve_steps(vm, &self.module_script)
    }
}

/// The steps of the resolve function of import.meta, given the argument specifier, with the module script whose
/// module record's import.meta it is.
/// https://html.spec.whatwg.org/multipage/webappapis.html#hostgetimportmetaproperties
fn resolve_steps(vm: &Vm, module_script: &CppCell) -> ThrowCompletionOr<Value> {
    let specifier = vm.argument(0);

    // 1. Set specifier to ? ToString(specifier).
    let specifier = specifier.to_utf16_string(vm)?;

    // 2. Let url be the result of resolving a module specifier given moduleScript and specifier.
    let module_script = module_script.non_null();
    let world_realm = javascript_state_of(module_script).world_realm();
    let url = match resolve_a_module_specifier(vm, Some(module_script), Utf16View::of_string(&specifier), world_realm) {
        Ok(url) => url,
        Err(message) => return vm.throw_completion_with_utf16_message(ErrorKind::TypeError, message),
    };

    // 3. Return the serialization of url.
    let url_string = Utf16String::from_utf8(url.as_str());
    Ok(Value::from_utf16_string(vm, url_string))
}

// https://html.spec.whatwg.org/multipage/webappapis.html#hostgetsupportedimportassertions
pub(crate) fn host_get_supported_import_attributes(_: &Vm) -> Vec<Utf16String> {
    // 1. Return « "type" ».
    vec![Utf16String::from_utf8("type")]
}
