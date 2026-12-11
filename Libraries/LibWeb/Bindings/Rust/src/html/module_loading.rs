/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HostLoadImportedModule, https://html.spec.whatwg.org/multipage/webappapis.html#hostloadimportedmodule, which the VM
//! of every agent calls. Resolving a module specifier and fetching the module script stay in LibWeb's C++ code, which
//! runs onSingleFetchComplete here once the fetch completes.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ForeignCellSlot, Gc, ImportedModulePayload,
    ImportedModuleReferrer, Module, ModuleRequest, Object, OwnedExecutionContext, Realm, ScriptOrModule, Throw,
    ThrowCompletionOr, Trace, Value, Vm, finish_loading_imported_module,
};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, current_settings_object};
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::promise::{ReactionSteps, react_to_promise};
use crate::bindings::realm_data::{realm_data, wrapper_world_if_set_up};
use crate::bindings::world::BrandedCallContext;
use crate::html::environments::{
    clean_up_after_running_a_callback, prepare_to_run_a_callback, realm_execution_context,
};
use crate::html::scripts::javascript_state_of;

unsafe extern "C" {
    /// Whether the global object of the settings object implements WorkletGlobalScope or ServiceWorkerGlobalScope.
    fn web_html_global_object_is_worklet_or_service_worker_global_scope(settings_object: *mut c_void) -> bool;

    /// The settings object of the HTML::Script.
    pub(crate) fn web_html_script_settings_object(script: *mut c_void) -> *mut c_void;

    /// Sets the [[ErrorToRethrow]] of the HTML::FetchContext to the error if it is null.

    /// Steps 7.2 to 7.5 of HostLoadImportedModule, given the HTML::Script (or null), the settings object, the realm of
    /// a wrapper world other than the main one that the load is for (or null), and the [[Specifier]] of the module
    /// request, an AK::Utf16FlyString, and its module type, an AK::Utf16String, which the caller lends. Returns 1 if
    /// resolving the module specifier throws and 2 if the module type is not allowed, writing the message of the
    /// TypeError to throw as an AK::Utf16String that the caller owns, and 0 otherwise.
    fn web_html_validate_module_request(
        referencing_script: *mut c_void,
        settings_object: *mut c_void,
        world_realm: *mut c_void,
        specifier: usize,
        module_type: usize,
        error_message: *mut usize,
    ) -> u8;

    /// Steps 8 and 10 to 16 of HostLoadImportedModule, given the HTML::Script (or null), the settings object, the realm
    /// of a wrapper world other than the main one that the module script is of (or null), the HTML::FetchContext (or
    /// null), the [[Specifier]] of the module request and its module type, as for web_html_validate_module_request(),
    /// and the cell that onSingleFetchComplete is given. Returns false, writing the message of the TypeError to throw
    /// as an AK::Utf16String that the caller owns, if resolving the module specifier throws. Otherwise, the fetch runs
    /// web_html_finish_loading_imported_module() once it completes.
    #[allow(clippy::too_many_arguments, reason = "the inputs of the fetch pass one by one")]
    fn web_html_fetch_imported_module(
        referencing_script: *mut c_void,
        settings_object: *mut c_void,
        world_realm: *mut c_void,
        load_state: *mut c_void,
        specifier: usize,
        module_type: usize,
        load: *mut c_void,
        error_message: *mut usize,
    ) -> bool;

    /// Runs the steps, an HTML::OnFetchScriptComplete, given the HTML::Script, or null.
    fn web_html_run_on_fetch_script_complete(on_complete: *mut c_void, script: *mut c_void);
}

/// What web_html_validate_module_request() finds of a module request.
const MODULE_REQUEST_VALID: u8 = 0;
const MODULE_REQUEST_RESOLUTION_THREW: u8 = 1;

/// The TypeError that resolving a module specifier threw, with the message.
fn resolution_error(vm: &Vm, world_realm: Option<Gc<Realm>>, message: Utf16String) -> Value {
    // NB: LibWeb throws the exceptions of resolving a module specifier as simple exceptions, whose TypeError is created
    //     where the VM throws one, rather than in the realm of the settings object. That of a load for a wrapper world
    //     other than the main one is created in the realm of that world, see world_realm_of_module_load().
    if let Some(realm) = world_realm {
        return Value::from_object(ErrorKind::TypeError.create(vm, realm, message).upcast::<Object>());
    }
    match vm.throw_completion_with_utf16_message::<()>(ErrorKind::TypeError, message) {
        Err(error) => error.value(),
        Ok(()) => unreachable!("a throw completion is thrown"),
    }
}

/// The realm of the wrapper world other than the main one that a module load of HostLoadImportedModule is for, given
/// its referencingScript and whether it has a loadState, or none if it is for the main world. The module scripts that
/// the load fetches, the module map that it looks them up in, and the errors that it creates are of that realm, and
/// the import map and the policies of the page do not govern it.
///
/// INTEROP: Script of a wrapper world other than the main one, such as the content script of an extension, has the
///          settings object of the principal realm, but every world has a module map, module instances, namespace
///          objects and errors of its own.
///
/// NB: A load without a loadState is that of import() or of the requested modules of a module that it imports, which
///     LibJS loads while code of the realm that it imports for runs. Such a load is for the world of the current realm,
///     whatever the referencing script is, so that code of a world never gets a module of another world. A function
///     of one world that script of another world creates, such as with the Function constructor of that world, has the
///     script of the other world as its ScriptOrModule. A load with a loadState is that of fetching the descendants of
///     a module script, which may run while code of another world runs, as when that code inserts a script element into
///     the page: it is for the world of the module script whose requested modules it loads.
fn world_realm_of_module_load(
    vm: &Vm,
    referencing_script: Option<NonNull<c_void>>,
    has_load_state: bool,
) -> Option<Gc<Realm>> {
    let world_realm_of_script = || referencing_script.and_then(|script| javascript_state_of(script).world_realm());
    if has_load_state {
        return world_realm_of_script();
    }
    let Some(realm) = vm.current_realm() else {
        return world_realm_of_script();
    };
    match wrapper_world_if_set_up(vm, realm) {
        Some(world) => (!world.is_main_world()).then_some(realm),
        None => world_realm_of_script(),
    }
}

/// The state that fetching the descendants of a module script loads its requested modules with, which
/// HostLoadImportedModule is given as loadState: its [[ErrorToRethrow]], and the HTML::FetchContext that holds the rest.
#[derive(Trace)]
struct LoadState {
    error_to_rethrow: Cell<Value>,
    fetch_context: CppCell,
}

static LOAD_STATE_CLASS: EmbedderClass<LoadState> = EmbedderClass::new("HTMLModuleLoadState");

impl EmbedderValue for LoadState {
    const CLASS: &'static EmbedderClass<Self> = &LOAD_STATE_CLASS;
}

/// The load state of HostLoadImportedModule, which LibJS gives as the host-defined cell of LoadRequestedModules.
///
/// # Safety
///
/// `load_state` must be a live load state.
unsafe fn load_state_from_host_defined(load_state: NonNull<c_void>) -> Gc<EmbedderCell<LoadState>> {
    // SAFETY: Guaranteed by the caller.
    unsafe { Gc::from_non_null(load_state.cast()) }
}

/// What onSingleFetchComplete is given besides the module script.
#[derive(Trace)]
struct ImportedModuleLoad {
    referrer: ImportedModuleReferrer,
    settings_object: CppEnvironmentSettingsObject,
    /// The realm of a wrapper world other than the main one that the module script is of, if the referrer is of one.
    world_realm: Option<Gc<Realm>>,
    load_state: Option<Gc<EmbedderCell<LoadState>>>,
    module_request: ModuleRequest,
    payload: ImportedModulePayload,
}

static IMPORTED_MODULE_LOAD_CLASS: EmbedderClass<ImportedModuleLoad> = EmbedderClass::new("HTMLImportedModuleLoad");

impl EmbedderValue for ImportedModuleLoad {
    const CLASS: &'static EmbedderClass<Self> = &IMPORTED_MODULE_LOAD_CLASS;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#module-type-from-module-request
pub(crate) fn module_type_from_module_request(module_request: &ModuleRequest) -> Utf16String {
    // 1. Let moduleType be "javascript-or-wasm".
    let mut module_type = Utf16String::from_utf8("javascript-or-wasm");

    // 2. If moduleRequest.[[Attributes]] has a Record entry such that entry.[[Key]] is "type", then:
    for entry in module_request.attributes.iter().filter(|entry| entry.key == "type") {
        // 1. If entry.[[Value]] is "javascript-or-wasm", then set moduleType to null.
        if entry.value == "javascript-or-wasm" {
            // FIXME: This should be null!
            module_type = Utf16String::from_utf8("");
        }
        // 2. Otherwise, set moduleType to entry.[[Value]].
        else {
            module_type = entry.value.clone();
        }
    }

    // 3. Return moduleType.
    module_type
}

/// If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, sets loadState.[[ErrorToRethrow]] to the
/// error.
fn set_error_to_rethrow_if_null(load_state: Option<Gc<EmbedderCell<LoadState>>>, error: Value) {
    if let Some(load_state) = load_state
        && load_state.error_to_rethrow.get().is_null()
    {
        load_state.error_to_rethrow.set(error);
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
    // SAFETY: LibJS gives the live load state that fetching the descendants of a module script loads with.
    let load_state = load_state.map(|load_state| unsafe { load_state_from_host_defined(load_state) });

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
    // NB: A record that LibWeb creates has its script as [[HostDefined]]. One that it does not, such as a script that
    //     tests parse without an HTML::Script, has no referencing script, as a realm referrer has none.
    let mut referrer = referrer;
    let mut referencing_script = match referrer {
        ImportedModuleReferrer::Script(script) => script.host_defined(),
        ImportedModuleReferrer::CyclicModule(module) => module.upcast::<Module>().host_defined(),
        ImportedModuleReferrer::Realm(_) => None,
    };
    // NB: See world_realm_of_module_load().
    let world_realm = world_realm_of_module_load(vm, referencing_script, load_state.is_some());
    // AD-HOC: The [[LoadedModules]] of a Script Record or a Cyclic Module Record hold the modules of one world. A load
    //         for a world other than that of the referencing script, such as that of a function of a world that script
    //         of another world created, has the realm of its world as the referrer, and no referencing script. So the
    //         base URL is the API base URL of the settings object, and the fetch options are the default ones.
    if load_state.is_none()
        && let Some(script) = referencing_script
        && javascript_state_of(script).world_realm() != world_realm
    {
        referrer = ImportedModuleReferrer::Realm(world_realm.unwrap_or_else(|| settings_object.realm()));
        referencing_script = None;
    }
    let referencing_script_pointer = referencing_script.map_or(core::ptr::null_mut(), NonNull::as_ptr);
    if let Some(referencing_script) = referencing_script {
        // 2. Set settingsObject to referencingScript's settings object.
        // SAFETY: The [[HostDefined]] of a record that LibWeb creates is its live HTML::Script, which keeps its live
        //         settings object.
        settings_object = unsafe {
            CppEnvironmentSettingsObject::from_raw(web_html_script_settings_object(referencing_script.as_ptr()))
        };
    }
    let world_realm_pointer = world_realm.map_or(core::ptr::null_mut(), |realm| realm.as_ptr().cast());
    let realm = world_realm.unwrap_or_else(|| settings_object.realm());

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
        let module_type = module_type_from_module_request(module_request);
        let mut error_message = 0;
        // SAFETY: The script and the settings object are live, the module request and the module type lend their
        //         strings for the call, and the out parameter outlives it.
        let validity = unsafe {
            web_html_validate_module_request(
                referencing_script_pointer,
                settings_object.as_ptr(),
                world_realm_pointer,
                module_request.module_specifier.raw_identity(),
                module_type.raw_identity(),
                &raw mut error_message,
            )
        };
        if validity != MODULE_REQUEST_VALID {
            // SAFETY: LibWeb writes a string that it gives up.
            let error_message = unsafe { Utf16String::from_raw_owned(error_message) };
            let error = if validity == MODULE_REQUEST_RESOLUTION_THREW {
                resolution_error(vm, world_realm, error_message)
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
        world_realm,
        load_state,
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
    // NB: The steps of fetching a single imported module script that run the module type from module request steps
    //     given moduleRequest are given the result.
    let module_type = module_type_from_module_request(module_request);
    let mut error_message = 0;
    // SAFETY: The script, the settings object, the load state and the cell are live, the module request and the module
    //         type lend their strings for the call, and the out parameter outlives it.
    let fetching = unsafe {
        web_html_fetch_imported_module(
            referencing_script_pointer,
            settings_object.as_ptr(),
            world_realm_pointer,
            load_state.map_or(core::ptr::null_mut(), |load_state| load_state.fetch_context.as_ptr()),
            module_request.module_specifier.raw_identity(),
            module_type.raw_identity(),
            load.as_ptr().cast(),
            &raw mut error_message,
        )
    };

    // 9. If the previous step threw an exception, then:
    if !fetching {
        // SAFETY: LibWeb writes a string that it gives up.
        let error_message = unsafe { Utf16String::from_raw_owned(error_message) };
        let resolution_error = resolution_error(vm, world_realm, error_message);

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

/// The HTML::ModuleMap of the realm, a realm of a wrapper world other than the main one, or null if it has none yet.
///
/// # Safety
///
/// `world_realm` must be a live realm of LibWeb.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_module_map_of_world_realm(world_realm: NonNull<c_void>) -> *mut c_void {
    // SAFETY: The caller passes a live realm.
    let realm = unsafe { Gc::<Realm>::from_non_null(world_realm.cast()) };
    realm_data(Vm::of_this_thread(), realm)
        .module_map
        .borrow()
        .as_ref()
        .map_or(core::ptr::null_mut(), CppCell::as_ptr)
}

/// Sets the HTML::ModuleMap of the realm, a realm of a wrapper world other than the main one, which keeps it alive.
///
/// # Safety
///
/// `world_realm` must be a live realm of LibWeb, and `module_map` a live HTML::ModuleMap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_set_module_map_of_world_realm(
    world_realm: NonNull<c_void>,
    module_map: NonNull<c_void>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live realm and a live module map.
    let (realm, module_map) = unsafe {
        (
            Gc::<Realm>::from_non_null(world_realm.cast()),
            CppCell::from_raw(module_map.as_ptr()),
        )
    };
    *realm_data(vm, realm).module_map.borrow_mut(vm) = Some(module_map);
}

/// onSingleFetchComplete of HostLoadImportedModule given moduleScript.
/// https://html.spec.whatwg.org/multipage/webappapis.html#hostloadimportedmodule
fn on_single_fetch_complete(vm: &Vm, load: &ImportedModuleLoad, module_script: Option<NonNull<c_void>>) {
    let realm = load.world_realm.unwrap_or_else(|| load.settings_object.realm());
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
            let module_script_state = javascript_state_of(module_script);
            let parse_error = module_script_state.parse_error();

            // 3. Otherwise, if moduleScript's parse error is not null, then:
            if !parse_error.is_null() {
                // 1. Let parseError be moduleScript's parse error.
                // 2. Set completion to ThrowCompletion(parseError).
                // 3. If loadState is not undefined and loadState.[[ErrorToRethrow]] is null, set
                //    loadState.[[ErrorToRethrow]] to parseError.
                set_error_to_rethrow_if_null(load.load_state, parse_error);
                Err(Throw::new(parse_error))
            }
            // 4. Otherwise, set completion to NormalCompletion(moduleScript's record).
            else {
                let record = module_script_state
                    .module_record()
                    .expect("a module script without a parse error has a record");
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

/// What the reactions to the promise of loading the descendants of a module script are given.
#[derive(Trace)]
struct ModuleScriptGraphLoad {
    module_script: CppCell,
    record: Gc<Module>,
    state: Gc<EmbedderCell<LoadState>>,
    on_complete: CppCell,
}

static MODULE_SCRIPT_GRAPH_LOAD_CLASS: EmbedderClass<ModuleScriptGraphLoad> =
    EmbedderClass::new("HTMLModuleScriptGraphLoad");

impl EmbedderValue for ModuleScriptGraphLoad {
    const CLASS: &'static EmbedderClass<Self> = &MODULE_SCRIPT_GRAPH_LOAD_CLASS;
}

fn set_error_to_rethrow(module_script: &CppCell, error: Value) {
    let module_script = NonNull::new(module_script.as_ptr()).expect("the module script is live");
    javascript_state_of(module_script).set_error_to_rethrow(error);
}

fn run_on_complete(on_complete: &CppCell, module_script: Option<&CppCell>) {
    // SAFETY: The steps and the module script are live.
    unsafe {
        web_html_run_on_fetch_script_complete(
            on_complete.as_ptr(),
            module_script.map_or(core::ptr::null_mut(), CppCell::as_ptr),
        );
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-the-descendants-of-and-link-a-module-script
fn on_loading_fulfilled(
    cx: &BrandedCallContext<'_>,
    load: Gc<EmbedderCell<ModuleScriptGraphLoad>>,
    _: Value,
) -> WebIdlResult<Value> {
    // 6. Upon fulfillment of loadingPromise, run the following steps:
    //     1. Perform record.Link().
    //        If this throws an exception, set result's error to rethrow to that exception.
    if let Err(error) = load.record.link(cx.vm()) {
        set_error_to_rethrow(&load.module_script, error.value());
    }

    //     2. Run onComplete given moduleScript.
    run_on_complete(&load.on_complete, Some(&load.module_script));

    Ok(Value::UNDEFINED)
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-the-descendants-of-and-link-a-module-script
fn on_loading_rejected(
    _: &BrandedCallContext<'_>,
    load: Gc<EmbedderCell<ModuleScriptGraphLoad>>,
    _: Value,
) -> WebIdlResult<Value> {
    // 7. Upon rejection of loadingPromise, run the following steps:
    let error_to_rethrow = load.state.error_to_rethrow.get();

    //     1. If state.[[ErrorToRethrow]] is not null, set moduleScript's error to rethrow to state.[[ErrorToRethrow]]
    //        and run onComplete given moduleScript.
    if !error_to_rethrow.is_null() {
        set_error_to_rethrow(&load.module_script, error_to_rethrow);
        run_on_complete(&load.on_complete, Some(&load.module_script));
    }
    //     2. Otherwise, run onComplete given null.
    else {
        run_on_complete(&load.on_complete, None);
    }

    Ok(Value::UNDEFINED)
}

/// Fetches the descendants of and links the HTML::ModuleScript that C++ lends, given the HTML::FetchContext that holds
/// the [[Destination]], the [[PerformFetch]] and the [[FetchClient]] of the state, the settings object that the steps
/// run as a callback of, and the steps to run on completion:
/// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-the-descendants-of-and-link-a-module-script
#[unsafe(no_mangle)]
pub extern "C" fn web_html_fetch_descendants_of_and_link_a_module_script(
    module_script: NonNull<c_void>,
    fetch_context: NonNull<c_void>,
    callback_settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    on_complete: NonNull<c_void>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends a live module script and steps.
    let (module_script, on_complete) = unsafe {
        (
            CppCell::from_raw(module_script.as_ptr()),
            CppCell::from_raw(on_complete.as_ptr()),
        )
    };

    // 1. Let record be moduleScript's record.
    let module_script_state =
        javascript_state_of(NonNull::new(module_script.as_ptr()).expect("the module script is live"));
    let record = module_script_state.module_record();

    // 2. If record is null, then:
    let Some(record) = record else {
        // 1. Set moduleScript's error to rethrow to moduleScript's parse error.
        module_script_state.set_error_to_rethrow(module_script_state.parse_error());

        // 2. Run onComplete given moduleScript.
        run_on_complete(&on_complete, Some(&module_script));

        // 3. Return.
        return;
    };

    // 3. Let state be Record { [[ErrorToRethrow]]: null, [[Destination]]: destination, [[PerformFetch]]: null,
    //    [[FetchClient]]: fetchClient }.
    // 4. If performFetch was given, set state.[[PerformFetch]] to performFetch.
    // NB: LibWeb's C++ code set the other fields in the fetch context.
    let state = LOAD_STATE_CLASS.allocate(vm, |_| LoadState {
        error_to_rethrow: Cell::new(Value::NULL),
        // SAFETY: C++ lends a live fetch context.
        fetch_context: unsafe { CppCell::from_raw(fetch_context.as_ptr()) },
    });

    // FIXME: These should most likely be steps in the spec.
    // NB: For reasons beyond my understanding, we cannot use a temporary execution context here. Performing a
    //     microtask checkpoint on the callback settings' responsible event loop prevents this from functioning
    //     properly. The end of the HTML parser would be run before an HTMLScriptElement's prepare the script element
    //     had a chance to set up the callback to mark it as ready properly, resulting in the event loop hanging
    //     forever awaiting for the script to be ready for parser execution.
    let callback_settings = CppEnvironmentSettingsObject::from_lent(callback_settings);
    vm.push_execution_context(realm_execution_context(&callback_settings));
    prepare_to_run_a_callback(vm, &callback_settings);

    // 5. Let loadingPromise be record.LoadRequestedModules(state).
    let host_defined = ForeignCellSlot::empty();
    // SAFETY: The state is live, and the slot keeps it alive.
    unsafe { host_defined.set(Some(state.as_non_null().cast())) };
    let loading_promise = record.load_requested_modules(vm, host_defined);

    let load = MODULE_SCRIPT_GRAPH_LOAD_CLASS.allocate(vm, |_| ModuleScriptGraphLoad {
        module_script,
        record,
        state,
        on_complete,
    });
    react_to_promise(
        vm,
        loading_promise,
        load,
        Some(on_loading_fulfilled as ReactionSteps<_>),
        Some(on_loading_rejected as ReactionSteps<_>),
    );

    clean_up_after_running_a_callback(vm, &callback_settings);
    vm.pop_execution_context();
}
