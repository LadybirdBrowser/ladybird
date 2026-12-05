/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HostLoadImportedModule, https://html.spec.whatwg.org/multipage/webappapis.html#hostloadimportedmodule, which the VM
//! of every agent calls. Resolving a module specifier and fetching the module script stay in LibWeb's C++ code, which
//! runs onSingleFetchComplete here once the fetch completes.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, Gc, ImportedModulePayload, ImportedModuleReferrer, Module,
    ModuleRequest, Object, OwnedExecutionContext, ScriptOrModule, Throw, ThrowCompletionOr, Trace, Value, Vm,
    finish_loading_imported_module,
};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, current_settings_object};
use crate::bindings::interface::with_temporary_execution_context;

unsafe extern "C" {
    /// Whether the global object of the settings object implements WorkletGlobalScope or ServiceWorkerGlobalScope.
    fn web_html_global_object_is_worklet_or_service_worker_global_scope(settings_object: *mut c_void) -> bool;

    /// The settings object of the HTML::Script.
    pub(crate) fn web_html_script_settings_object(script: *mut c_void) -> *mut c_void;

    /// Sets the [[ErrorToRethrow]] of the HTML::FetchContext to the error if it is null.
    fn web_html_fetch_context_set_error_to_rethrow_if_null(fetch_context: *mut c_void, error: u64);

    /// Steps 7.2 to 7.5 of HostLoadImportedModule, given the HTML::Script (or null), the settings object, and the
    /// [[Specifier]] of the module request, an AK::Utf16FlyString, and the value of its "type" attribute (or zero if it
    /// has none), an AK::Utf16String, which the caller lends. Returns 1 if resolving the module specifier
    /// throws and 2 if the module type is not allowed, writing the message of the TypeError to throw as an
    /// AK::Utf16String that the caller owns, and 0 otherwise.
    fn web_html_validate_module_request(
        referencing_script: *mut c_void,
        settings_object: *mut c_void,
        specifier: usize,
        type_attribute: usize,
        error_message: *mut usize,
    ) -> u8;

    /// Steps 8 and 10 to 16 of HostLoadImportedModule, given the HTML::Script (or null), the settings object, the
    /// HTML::FetchContext (or null), the [[Specifier]] of the module request and the value of its "type" attribute, as
    /// for web_html_validate_module_request(), and the cell that onSingleFetchComplete is given. Returns false, writing
    /// the message of the TypeError to throw as an AK::Utf16String that the caller owns, if resolving the module
    /// specifier throws. Otherwise, the fetch runs web_html_finish_loading_imported_module() once it completes.
    #[allow(clippy::too_many_arguments, reason = "the inputs of the fetch pass one by one")]
    fn web_html_fetch_imported_module(
        referencing_script: *mut c_void,
        settings_object: *mut c_void,
        load_state: *mut c_void,
        specifier: usize,
        type_attribute: usize,
        load: *mut c_void,
        error_message: *mut usize,
    ) -> bool;

    /// The parse error of the HTML::Script, a module script, and its record (null if it has none).
    fn web_html_module_script_parse_error_and_record(
        script: *mut c_void,
        parse_error: *mut u64,
        record: *mut *mut c_void,
    );
}

/// What web_html_validate_module_request() finds of a module request.
const MODULE_REQUEST_VALID: u8 = 0;
const MODULE_REQUEST_RESOLUTION_THREW: u8 = 1;

/// The TypeError that resolving a module specifier threw, with the message.
fn resolution_error(vm: &Vm, message: Utf16String) -> Value {
    // NB: LibWeb throws the exceptions of resolving a module specifier as simple exceptions, whose TypeError is created
    //     where the VM throws one, rather than in the realm of the settings object.
    match vm.throw_completion_with_utf16_message::<()>(ErrorKind::TypeError, message) {
        Err(error) => error.value(),
        Ok(()) => unreachable!("a throw completion is thrown"),
    }
}

/// What onSingleFetchComplete is given besides the module script.
#[derive(Trace)]
struct ImportedModuleLoad {
    referrer: ImportedModuleReferrer,
    settings_object: CppEnvironmentSettingsObject,
    load_state: Option<CppCell>,
    module_request: ModuleRequest,
    payload: ImportedModulePayload,
}

static IMPORTED_MODULE_LOAD_CLASS: EmbedderClass<ImportedModuleLoad> = EmbedderClass::new("HTMLImportedModuleLoad");

impl EmbedderValue for ImportedModuleLoad {
    const CLASS: &'static EmbedderClass<Self> = &IMPORTED_MODULE_LOAD_CLASS;
}

/// The value of the "type" attribute of the module request as an AK::Utf16String that the caller lends, or zero if it
/// has none.
fn type_attribute_of(module_request: &ModuleRequest) -> usize {
    module_request
        .attributes
        .iter()
        .find(|attribute| attribute.key == "type")
        .map_or(0, |attribute| attribute.value.raw_identity())
}

/// If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, sets loadState.[[ErrorToRethrow]] to the
/// error.
fn set_error_to_rethrow_if_null(load_state: Option<NonNull<c_void>>, error: Value) {
    if let Some(load_state) = load_state {
        // SAFETY: The load state of HostLoadImportedModule is a live HTML::FetchContext, and the error is live.
        unsafe { web_html_fetch_context_set_error_to_rethrow_if_null(load_state.as_ptr(), error.to_raw()) };
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#hostloadimportedmodule
pub(crate) fn host_load_imported_module(
    vm: &Vm,
    referrer: ImportedModuleReferrer,
    module_request: &ModuleRequest,
    load_state: Option<NonNull<c_void>>,
    payload: ImportedModulePayload,
) {
    // 1. Let settingsObject be the current settings object.
    let mut settings_object = current_settings_object(vm);

    // 2. If settingsObject's global object implements WorkletGlobalScope or ServiceWorkerGlobalScope and loadState is
    //    undefined, then:
    // SAFETY: The settings object is live.
    if load_state.is_none()
        && unsafe { web_html_global_object_is_worklet_or_service_worker_global_scope(settings_object.as_ptr()) }
    {
        // 1. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(a new TypeError)).
        let error = ErrorKind::TypeError.create(
            vm,
            settings_object.realm(),
            Utf16String::from_utf8("Dynamic Import not available for Worklets or ServiceWorkers"),
        );
        finish_loading_imported_module(
            vm,
            referrer,
            module_request,
            payload,
            Err(Throw::new(Value::from_object(error.upcast::<Object>()))),
        );

        // 2. Return.
        return;
    }

    // 3. Let referencingScript be null.
    // 4. Let originalFetchOptions be the default script fetch options.
    // 5. Let fetchReferrer be "client".
    // NB: LibWeb reads originalFetchOptions and fetchReferrer from referencingScript when it fetches, in steps 10 and 16.
    // 6. If referrer is a Script Record or a Cyclic Module Record, then:
    //    1. Set referencingScript to referrer.[[HostDefined]].
    let referencing_script = match referrer {
        ImportedModuleReferrer::Script(script) => Some(script.host_defined()),
        ImportedModuleReferrer::CyclicModule(module) => Some(module.upcast::<Module>().host_defined()),
        ImportedModuleReferrer::Realm(_) => None,
    }
    .map(|host_defined| host_defined.expect("LibWeb creates every record with its script as [[HostDefined]]"));
    let referencing_script_pointer = referencing_script.map_or(core::ptr::null_mut(), NonNull::as_ptr);
    if let Some(referencing_script) = referencing_script {
        // 2. Set settingsObject to referencingScript's settings object.
        // SAFETY: The [[HostDefined]] of a record that LibWeb creates is its live HTML::Script, which keeps its live
        //         settings object.
        settings_object = unsafe {
            CppEnvironmentSettingsObject::from_raw(web_html_script_settings_object(referencing_script.as_ptr()))
        };
    }
    let realm = settings_object.realm();

    // 7. If referrer is a Cyclic Module Record and moduleRequest is equal to the first element of
    //    referrer.[[RequestedModules]], then:
    if let ImportedModuleReferrer::CyclicModule(module) = referrer
        && module.requested_modules().first() == Some(module_request)
    {
        // 1. For each ModuleRequest record requested of referrer.[[RequestedModules]]:
        for requested in module.requested_modules() {
            // 1. If moduleRequest.[[Attributes]] contains a Record entry such that entry.[[Key]] is not "type", then:
            if requested.attributes.iter().any(|attribute| attribute.key != "type") {
                // 1. Let error be a new SyntaxError exception.
                let error = ErrorKind::SyntaxError.create(
                    vm,
                    realm,
                    Utf16String::from_utf8("Module request attributes must only contain a type attribute"),
                );
                let error = Value::from_object(error.upcast::<Object>());

                // 2. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set
                //    loadState.[[ErrorToRethrow]] to error.
                set_error_to_rethrow_if_null(load_state, error);

                // 3. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(error)).
                finish_loading_imported_module(vm, referrer, module_request, payload, Err(Throw::new(error)));

                // 4. Return.
                return;
            }
        }

        // 2. Resolve a module specifier given referencingScript and moduleRequest.[[Specifier]], catching any
        //    exceptions. If they throw an exception, let resolutionError be the thrown exception.
        // 3. If the previous step threw an exception, then:
        //    1. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set
        //       loadState.[[ErrorToRethrow]] to resolutionError.
        //    2. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(resolutionError)).
        //    3. Return.
        // 4. Let moduleType be the result of running the module type from module request steps given moduleRequest.
        // 5. If the result of running the module type allowed steps given moduleType and settingsObject is false, then:
        //    1. Let error be a new TypeError exception.
        //    2. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set
        //       loadState.[[ErrorToRethrow]] to error.
        //    3. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(error)).
        //    4. Return
        let mut error_message = 0;
        // SAFETY: The script and the settings object are live, the module request lends its strings for the call, and
        //         the out parameter outlives it.
        let validity = unsafe {
            web_html_validate_module_request(
                referencing_script_pointer,
                settings_object.as_ptr(),
                module_request.module_specifier.raw_identity(),
                type_attribute_of(module_request),
                &raw mut error_message,
            )
        };
        if validity != MODULE_REQUEST_VALID {
            // SAFETY: LibWeb writes a string that it gives up.
            let error_message = unsafe { Utf16String::from_raw_owned(error_message) };
            let error = if validity == MODULE_REQUEST_RESOLUTION_THREW {
                resolution_error(vm, error_message)
            } else {
                Value::from_object(ErrorKind::TypeError.create(vm, realm, error_message).upcast::<Object>())
            };
            set_error_to_rethrow_if_null(load_state, error);
            finish_loading_imported_module(vm, referrer, module_request, payload, Err(Throw::new(error)));
            return;
        }

        // NOTE: This step is essentially validating all of the requested module specifiers and type attributes when
        //       the first call to HostLoadImportedModule for a static module dependency list is made, to avoid further
        //       loading operations in the case any one of the dependencies has a static error. We treat a module with
        //       unresolvable module specifiers or unsupported type attributes the same as one that cannot be parsed;
        //       in both cases, a syntactic issue makes it impossible to ever contemplate linking the module later.
    }

    // NB: Fetching a single imported module script asserts this, as HostGetSupportedImportAttributes only asks for "type"
    //     attributes.
    assert!(
        module_request
            .attributes
            .iter()
            .all(|attribute| attribute.key == "type"),
        "a module request that is fetched only has \"type\" attributes"
    );

    let load = IMPORTED_MODULE_LOAD_CLASS.allocate(vm, |_| ImportedModuleLoad {
        referrer,
        settings_object: settings_object.clone(),
        // SAFETY: The load state of HostLoadImportedModule is a live HTML::FetchContext.
        load_state: load_state.map(|load_state| unsafe { CppCell::from_raw(load_state.as_ptr()) }),
        module_request: module_request.clone(),
        payload,
    });

    // 8. Let url be the result of resolving a module specifier given referencingScript and moduleRequest.[[Specifier]],
    //    catching any exceptions. If they throw an exception, let resolutionError be the thrown exception.
    // 10. Let fetchOptions be the result of getting the descendant script fetch options given originalFetchOptions,
    //     url, and settingsObject.
    // 11. Let destination be "script".
    // 12. Let fetchClient be settingsObject.
    // 15. If loadState is not undefined, then:
    //     1. Set destination to loadState.[[Destination]].
    //     2. Set fetchClient to loadState.[[FetchClient]].
    // 16. Fetch a single imported module script given url, fetchClient, destination, fetchOptions, settingsObject,
    //     fetchReferrer, moduleRequest, and onSingleFetchComplete as defined below. If loadState is not undefined and
    //     loadState.[[PerformFetch]] is not null, pass loadState.[[PerformFetch]] along as well.
    let mut error_message = 0;
    // SAFETY: The script, the settings object, the load state and the cell are live, the module request lends its
    //         strings for the call, and the out parameter outlives it.
    let fetching = unsafe {
        web_html_fetch_imported_module(
            referencing_script_pointer,
            settings_object.as_ptr(),
            load_state.map_or(core::ptr::null_mut(), NonNull::as_ptr),
            module_request.module_specifier.raw_identity(),
            type_attribute_of(module_request),
            load.as_ptr().cast(),
            &raw mut error_message,
        )
    };

    // 9. If the previous step threw an exception, then:
    if !fetching {
        // SAFETY: LibWeb writes a string that it gives up.
        let error_message = unsafe { Utf16String::from_raw_owned(error_message) };
        let resolution_error = resolution_error(vm, error_message);

        // 1. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set loadState.[[ErrorToRethrow]]
        //    to resolutionError.
        set_error_to_rethrow_if_null(load_state, resolution_error);

        // 2. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, ThrowCompletion(resolutionError)).
        with_temporary_execution_context(realm, || {
            finish_loading_imported_module(vm, referrer, module_request, payload, Err(Throw::new(resolution_error)));
        });

        // 3. Return.
    }
}

/// onSingleFetchComplete of HostLoadImportedModule given moduleScript.
/// https://html.spec.whatwg.org/multipage/webappapis.html#hostloadimportedmodule
fn on_single_fetch_complete(vm: &Vm, load: &ImportedModuleLoad, module_script: Option<NonNull<c_void>>) {
    let realm = load.settings_object.realm();
    let mut module = None;

    // 1. Let completion be null.
    let completion: ThrowCompletionOr<Gc<Module>> = match module_script {
        // 2. If moduleScript is null, then set completion to ThrowCompletion(a new TypeError).
        None => {
            let mut message: Vec<u16> = "Loading imported module '".encode_utf16().collect();
            message.extend_from_slice(&load.module_request.module_specifier.to_utf16());
            message.extend("' failed.".encode_utf16());
            let error = ErrorKind::TypeError.create(vm, realm, Utf16String::from_utf16(&message));
            Err(Throw::new(Value::from_object(error.upcast::<Object>())))
        }
        Some(module_script) => {
            let mut parse_error = 0;
            let mut record = core::ptr::null_mut();
            // SAFETY: The module script is live, and the out parameters outlive the call.
            unsafe {
                web_html_module_script_parse_error_and_record(
                    module_script.as_ptr(),
                    &raw mut parse_error,
                    &raw mut record,
                );
            }
            // SAFETY: LibWeb writes the parse error of the script, which the script keeps alive.
            let parse_error = unsafe { Value::from_raw(parse_error) };

            // 3. Otherwise, if moduleScript's parse error is not null, then:
            if !parse_error.is_null() {
                // 1. Let parseError be moduleScript's parse error.
                // 2. Set completion to ThrowCompletion(parseError).
                // 3. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set
                //    loadState.[[ErrorToRethrow]] to parseError.
                if let Some(load_state) = &load.load_state {
                    set_error_to_rethrow_if_null(NonNull::new(load_state.as_ptr()), parse_error);
                }
                Err(Throw::new(parse_error))
            }
            // 4. Otherwise, set completion to NormalCompletion(moduleScript's record).
            else {
                let record =
                    NonNull::new(record.cast::<Module>()).expect("a module script without a parse error has a record");
                // SAFETY: LibWeb writes the live record of the script, which the script keeps alive.
                let record = unsafe { Gc::from_non_null(record) };
                module = Some(record);
                Ok(record)
            }
        }
    };

    // 5. Perform FinishLoadingImportedModule(referrer, moduleRequest, payload, completion).
    // AD-HOC: To ensure that LibJS can find the module on the stack, we push a new execution context.
    let module_execution_context = OwnedExecutionContext::create(0, 0, 0);
    module_execution_context.set_realm(Some(realm));
    if let Some(module) = module {
        module_execution_context.set_script_or_module(ScriptOrModule::Module(module));
    }
    vm.push_execution_context(module_execution_context.as_non_null());

    finish_loading_imported_module(vm, load.referrer, &load.module_request, load.payload, completion);

    assert_eq!(
        vm.running_execution_context(),
        Some(module_execution_context.as_non_null()),
        "the execution context of the module is running"
    );
    vm.pop_execution_context();
}

/// Runs onSingleFetchComplete of HostLoadImportedModule given the HTML::Script, a module script, or null, for the
/// fetch that web_html_fetch_imported_module() started with the cell.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_finish_loading_imported_module(load: NonNull<c_void>, module_script: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: LibWeb passes the cell that host_load_imported_module() made, which the fetch kept alive.
    let load = unsafe { Gc::from_non_null(load.cast::<EmbedderCell<ImportedModuleLoad>>()) };
    on_single_fetch_complete(vm, &load, NonNull::new(module_script));
}
