/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Calling scripts, https://html.spec.whatwg.org/multipage/webappapis.html#calling-scripts, and the entry and incumbent
//! concepts, https://html.spec.whatwg.org/multipage/webappapis.html#realms-settings-objects-global-objects, with the
//! state of the surrounding agent that they keep. The environment settings objects themselves stay in C++, whose
//! callers reach these algorithms through the exports at the end of the module.

use core::cell::{OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};

use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, ExecutionContext, Gc, GcRefCell, Must, Object, OwnedExecutionContext,
    Realm, ScriptOrModule, SharedArrayBufferBinding, Trace, Vm, wrappable_of,
};
use liburl_rust::Url;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, current_settings_object, settings_object_of_realm,
};
use crate::bindings::global_object::{CppWindow, global_object_is_window, window_from_global_object};
use crate::bindings::intrinsics::css_style_sheet_is_exposed;
use crate::bindings::realm_data::realm_data;
use crate::bindings::world_realms::register_realm_of_world;
use crate::bindings::wrapper::{create_wrapper, remember_global_object_wrapper};
use crate::html::microtask_queue::{EventLoopOfAgent, Microtask, perform_a_microtask_checkpoint};
use crate::html::window_proxy::ensure_window_proxy_object;

unsafe extern "C" {
    /// The offset of the realm execution context of an HTML::EnvironmentSettingsObject, a RealmExecutionContext cell
    /// that the settings object keeps alive and holds in a pointer at that offset.
    static web_html_environment_settings_object_realm_execution_context_offset: usize;

    fn web_html_is_scripting_disabled(settings_object: *mut c_void) -> bool;
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#realm-execution-context
///
/// The realm execution context of a new realm, which C++ keeps in this cell, as the environment settings object of the
/// realm, or else the owner of a realm of a wrapper world, does. Only these bindings read it.
#[derive(Trace)]
pub(crate) struct RealmExecutionContext {
    context: OwnedExecutionContext,
}

static REALM_EXECUTION_CONTEXT_CLASS: EmbedderClass<RealmExecutionContext> =
    EmbedderClass::new("RealmExecutionContext");

impl EmbedderValue for RealmExecutionContext {
    const CLASS: &'static EmbedderClass<Self> = &REALM_EXECUTION_CONTEXT_CLASS;
}

/// The realm execution context in the RealmExecutionContext cell that C++ passes.
///
/// # Safety
///
/// `cell` must be a live RealmExecutionContext cell, which keeps the context alive.
pub(crate) unsafe fn realm_execution_context_of_cell(cell: NonNull<c_void>) -> NonNull<ExecutionContext> {
    // SAFETY: Guaranteed by the caller.
    let cell = unsafe { Gc::<EmbedderCell<RealmExecutionContext>>::from_non_null(cell.cast()) };
    cell.context.as_non_null()
}

/// The realm of the realm execution context in the RealmExecutionContext cell that C++ passes.
///
/// # Safety
///
/// As for realm_execution_context_of_cell().
unsafe fn realm_of_cell(cell: NonNull<c_void>) -> Gc<Realm> {
    // SAFETY: Guaranteed by the caller, and the cell keeps the context and its realm alive.
    unsafe { realm_execution_context_of_cell(cell).as_ref() }
        .realm()
        .expect("a realm execution context has a realm")
}

/// What the algorithms of this module and of the microtask queue keep for the surrounding agent.
#[derive(Default, Trace)]
pub(crate) struct AgentData {
    /// The event loop of the agent, https://html.spec.whatwg.org/multipage/webappapis.html#concept-agent-event-loop
    event_loop: Option<EventLoopOfAgent>,
    /// The microtask queue of the agent's event loop, https://html.spec.whatwg.org/multipage/webappapis.html#microtask-queue
    pub(crate) microtask_queue: GcRefCell<VecDeque<Microtask>>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#backup-incumbent-settings-object-stack
    // NB: The spec gives every event loop one. An agent has one event loop, so its stack is kept here.
    backup_incumbent_settings_object_stack: GcRefCell<Vec<CppEnvironmentSettingsObject>>,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#skip-when-determining-incumbent-counter
    // NB: Only the execution contexts whose counter is not zero, with the counter, which saves execution contexts the
    //     room for one.
    #[gc(untraced = "the execution contexts are on the execution context stack, which the VM traces")]
    skip_when_determining_incumbent_counters: RefCell<Vec<(NonNull<ExecutionContext>, u32)>>,
    /// The global object wrappers of the realms being set up, which nothing else keeps alive until the bindings
    /// remember them for their realm, see wrapper.rs. The agent keeps them, so that a realm whose set up never
    /// finishes leaves nothing behind that outlives the heap of its VM.
    pub(crate) global_object_wrappers_of_realms_being_set_up: GcRefCell<Vec<Gc<Object>>>,
    /// The hashes of the date strings that the agent logged it could not parse, see diagnostic_hooks.rs.
    #[gc(untraced)]
    pub(crate) logged_unrecognized_date_string_hashes: RefCell<HashSet<u64>>,
    /// The names of the accessors of the CSS properties, which every realm of the agent defines, see
    /// css_style_properties.rs.
    #[gc(untraced)]
    pub(crate) css_property_accessor_names: OnceCell<Rc<[(Utf16FlyString, u32)]>>,
}

static AGENT_DATA_CLASS: EmbedderClass<AgentData> = EmbedderClass::new("HTMLScriptingAgentData");

impl EmbedderValue for AgentData {
    const CLASS: &'static EmbedderClass<Self> = &AGENT_DATA_CLASS;
}

impl AgentData {
    /// The event loop of the agent, which the agent has from its set up on.
    #[inline]
    pub(crate) fn event_loop(&self) -> &EventLoopOfAgent {
        self.event_loop.as_ref().expect("the agent has an event loop")
    }
}

/// Sets up the data of the surrounding agent, with its event loop, which the agent does before it runs any script.
pub(crate) fn set_up_agent_data(vm: &Vm, event_loop: EventLoopOfAgent) {
    assert!(vm.agent_data::<AgentData>().is_none(), "an agent is set up once");
    let data = AGENT_DATA_CLASS.allocate(vm, |_| AgentData {
        event_loop: Some(event_loop),
        ..AgentData::default()
    });
    vm.set_agent_data(data);
}

/// The data of the surrounding agent, which the first use in an agent creates.
#[inline]
pub(crate) fn agent_data(vm: &Vm) -> Gc<EmbedderCell<AgentData>> {
    if let Some(data) = vm.agent_data::<AgentData>() {
        return data;
    }
    create_agent_data(vm)
}

#[cold]
fn create_agent_data(vm: &Vm) -> Gc<EmbedderCell<AgentData>> {
    let data = AGENT_DATA_CLASS.allocate(vm, |_| AgentData::default());
    vm.set_agent_data(data);
    data
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#realm-execution-context
pub(crate) fn realm_execution_context(settings: &CppEnvironmentSettingsObject) -> NonNull<ExecutionContext> {
    // SAFETY: The settings object is live.
    unsafe { realm_execution_context_of_raw_settings_object(settings.as_ptr()) }
}

/// realm_execution_context(), for a settings object that C++ passes.
///
/// # Safety
///
/// `settings` must be a live HTML::EnvironmentSettingsObject.
pub(crate) unsafe fn realm_execution_context_of_raw_settings_object(
    settings: *mut c_void,
) -> NonNull<ExecutionContext> {
    // SAFETY: The caller passes a live settings object, which keeps its realm execution context alive and holds it in
    //         a pointer at that offset from its construction on.
    unsafe {
        let offset = web_html_environment_settings_object_realm_execution_context_offset;
        let cell = settings.byte_add(offset).cast::<*mut c_void>().read();
        realm_execution_context_of_cell(NonNull::new(cell).expect("a settings object has a realm execution context"))
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#prepare-to-run-script
pub(crate) fn prepare_to_run_script(vm: &Vm, settings: &CppEnvironmentSettingsObject) {
    // 1. Push settings's realm execution context onto the JavaScript execution context stack; it is now the running
    //    JavaScript execution context.
    vm.push_execution_context(realm_execution_context(settings));

    // FIXME: 2. Add settings to the surrounding agent's event loop's currently running task's script evaluation
    //           environment settings object set.
}

// https://html.spec.whatwg.org/multipage/webappapis.html#clean-up-after-running-script
pub(crate) fn clean_up_after_running_script(vm: &Vm, settings: &CppEnvironmentSettingsObject) {
    // 1. Assert: settings's realm execution context is the running JavaScript execution context.
    assert_eq!(
        vm.running_execution_context(),
        Some(realm_execution_context(settings)),
        "the realm execution context of the settings object is running"
    );

    // 2. Remove settings's realm execution context from the JavaScript execution context stack.
    vm.pop_execution_context();

    // 3. If the JavaScript execution context stack is now empty, perform a microtask checkpoint. (If this runs scripts,
    //    these algorithms will be invoked reentrantly.)
    if vm.running_execution_context().is_none() {
        perform_a_microtask_checkpoint(vm);
    }
}

/// Runs the steps with the settings object prepared to run script and to run a callback, and cleans up after both, as
/// an HTML::TemporaryExecutionContext with CallbacksEnabled::Yes does for C++.
pub(crate) fn with_settings_prepared_to_run_a_callback<R>(
    vm: &Vm,
    settings: &CppEnvironmentSettingsObject,
    steps: impl FnOnce() -> R,
) -> R {
    prepare_to_run_script(vm, settings);
    prepare_to_run_a_callback(vm, settings);
    let result = steps();
    // NB: In the reverse order, so that the callback cleanup finds the topmost script-having execution context that its
    //     preparation found.
    clean_up_after_running_a_callback(vm, settings);
    clean_up_after_running_script(vm, settings);
    result
}

/// Runs the steps with the realm as the current realm, once its settings object was prepared to run script, and with
/// the script or module as that of the realm's execution context.
///
/// NB: The settings object of the realm of a wrapper world other than the main one is that of the realm of the main
///     world, whose realm execution context preparing to run script pushed. Such a realm gets an execution context of
///     its own on top of that while the steps run, so that what they create in the current realm, as the TypeError of
///     a revoked Proxy or of an operation of a user object that is not callable, is of its world.
pub(crate) fn run_in_realm_of_world<R>(
    vm: &Vm,
    realm: Gc<Realm>,
    settings: &CppEnvironmentSettingsObject,
    script_or_module: ScriptOrModule,
    steps: impl FnOnce() -> R,
) -> R {
    if settings.realm() == realm {
        return steps();
    }
    let context = OwnedExecutionContext::create(0, 0, 0);
    context.set_realm(Some(realm));
    context.set_script_or_module(script_or_module);
    vm.push_execution_context(context.as_non_null());
    let result = steps();
    assert_eq!(vm.pop_execution_context(), context.as_non_null());
    result
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#topmost-script-having-execution-context
fn topmost_script_having_execution_context(vm: &Vm) -> Option<NonNull<ExecutionContext>> {
    // Here, the topmost script-having execution context is the topmost entry of the JavaScript execution context stack
    // that has a non-null ScriptOrModule component, or null if there is no such entry in the JavaScript execution
    // context stack.
    vm.last_execution_context_matching(|context| {
        // SAFETY: The VM passes a live context of its stack.
        !matches!(unsafe { context.as_ref() }.script_or_module(), ScriptOrModule::Empty)
    })
}

// https://html.spec.whatwg.org/multipage/webappapis.html#prepare-to-run-a-callback
pub(crate) fn prepare_to_run_a_callback(vm: &Vm, settings: &CppEnvironmentSettingsObject) {
    let data = agent_data(vm);

    // 1. Push settings onto the backup incumbent settings object stack.
    data.backup_incumbent_settings_object_stack
        .borrow_mut(vm)
        .push(settings.clone());

    // 2. Let context be the topmost script-having execution context.
    // 3. If context is not null, increment context's skip-when-determining-incumbent counter.
    if let Some(context) = topmost_script_having_execution_context(vm) {
        let mut counters = data.skip_when_determining_incumbent_counters.borrow_mut();
        match counters.iter_mut().find(|(counted, _)| *counted == context) {
            Some((_, count)) => *count += 1,
            None => counters.push((context, 1)),
        }
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#clean-up-after-running-a-callback
pub(crate) fn clean_up_after_running_a_callback(vm: &Vm, settings: &CppEnvironmentSettingsObject) {
    let data = agent_data(vm);

    // 1. Let context be the topmost script-having execution context.
    // 2. If context is not null, decrement context's skip-when-determining-incumbent counter.
    if let Some(context) = topmost_script_having_execution_context(vm) {
        let mut counters = data.skip_when_determining_incumbent_counters.borrow_mut();
        let index = counters
            .iter()
            .position(|(counted, _)| *counted == context)
            .expect("the topmost script-having execution context has a skip-when-determining-incumbent counter");
        let count = &mut counters[index].1;
        assert!(*count > 0);
        *count -= 1;
        if *count == 0 {
            counters.remove(index);
        }
    }

    let mut stack = data.backup_incumbent_settings_object_stack.borrow_mut(vm);

    // 3. Assert: the topmost entry of the backup incumbent settings object stack is settings.
    assert!(
        stack.last().is_some_and(|top| top.as_ptr() == settings.as_ptr()),
        "the settings object is the topmost entry of the backup incumbent settings object stack"
    );

    // 4. Remove settings from the backup incumbent settings object stack.
    stack.pop();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#incumbent-settings-object
pub(crate) fn incumbent_settings_object(vm: &Vm) -> CppEnvironmentSettingsObject {
    // 1. Let context be the topmost script-having execution context.
    let context = topmost_script_having_execution_context(vm);

    // 2. If context is null, or if context's skip-when-determining-incumbent counter is greater than zero:
    let skips_context = |context: NonNull<ExecutionContext>| {
        let data = agent_data(vm);
        let counters = data.skip_when_determining_incumbent_counters.borrow();
        counters.iter().any(|(counted, _)| *counted == context)
    };
    let context = match context {
        Some(context) if !skips_context(context) => context,
        _ => {
            let data = agent_data(vm);
            let stack = data.backup_incumbent_settings_object_stack.borrow();

            // 1. Assert: the backup incumbent settings object stack is not empty.
            // NB: If this assertion fails, it's because the incumbent settings object was used with no involvement of
            //     JavaScript.
            // 2. Return the topmost entry of the backup incumbent settings object stack.
            return stack
                .last()
                .expect("the backup incumbent settings object stack is not empty")
                .clone();
        }
    };

    // 3. Return context's Realm component's settings object.
    // SAFETY: The context is live, on the stack of the VM.
    let realm = unsafe { context.as_ref() }
        .realm()
        .expect("a script-having execution context has a realm");
    settings_object_of_realm(vm, realm)
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-incumbent-global
pub(crate) fn incumbent_window(vm: &Vm) -> CppWindow {
    // Similarly, the incumbent global object is the global object of the incumbent settings object.
    window_from_global_object(incumbent_settings_object(vm).global_object())
        .expect("the incumbent global object is a Window")
}

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-entry-realm
fn entry_realm(vm: &Vm) -> Gc<Realm> {
    // With this in hand, we define the entry execution context to be the most recently pushed item in the JavaScript
    // execution context stack that is a realm execution context. The entry realm is the entry execution context's Realm
    // component.
    let entry_execution_context = vm
        .last_execution_context_matching(|context| {
            // SAFETY: The VM passes a live context of its stack.
            let frame = unsafe { context.as_ref() };
            // A realm execution context has no function. Skip function calls before
            // resolving their realms and looking up the corresponding settings objects.
            if frame.function.get().is_some() {
                return false;
            }
            let Some(realm) = frame.realm() else {
                return false;
            };
            realm_execution_context(&settings_object_of_realm(vm, realm)) == context
        })
        .expect("there is an entry execution context");
    // SAFETY: The context is live, on the stack of the VM.
    unsafe { entry_execution_context.as_ref() }
        .realm()
        .expect("a realm execution context has a realm")
}

// https://html.spec.whatwg.org/multipage/webappapis.html#entry-settings-object
pub(crate) fn entry_settings_object(vm: &Vm) -> CppEnvironmentSettingsObject {
    // Then, the entry settings object is the environment settings object of the entry realm.
    settings_object_of_realm(vm, entry_realm(vm))
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#specifier-resolution-record
pub(crate) struct SpecifierResolution {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#specifier-resolution-record-serialized-base-url
    pub(crate) serialized_base_url: Utf16String,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#specifier-resolution-record-specifier
    pub(crate) specifier: Utf16String,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#specifier-resolution-record-as-url
    // NOTE: Implementations can replace specifier as a URL with a boolean that indicates that the specifier is either
    //       bare or URL-like that is special.
    pub(crate) specifier_is_bare_or_url_like_that_is_special: bool,
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#add-module-to-resolved-module-set
pub(crate) fn add_module_to_resolved_module_set(
    vm: &Vm,
    settings_object: &CppEnvironmentSettingsObject,
    serialized_base_url: Utf16String,
    normalized_specifier: Utf16String,
    as_url: Option<&Url>,
) {
    // 1. Let global be settingsObject's global object.
    let realm = settings_object.realm();

    // 2. If global does not implement Window, then return.
    if !global_object_is_window(realm.global_object()) {
        return;
    }

    // 3. Let record be a new specifier resolution record, with serialized base URL set to serializedBaseURL, specifier
    //    set to normalizedSpecifier, and specifier as a URL set to asURL.
    let record = SpecifierResolution {
        serialized_base_url,
        specifier: normalized_specifier,
        specifier_is_bare_or_url_like_that_is_special: as_url.is_none_or(Url::is_special),
    };

    // 4. Append record to global's resolved module set.
    realm_data(vm, realm).resolved_module_set.borrow_mut().push(record);
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-noscript
pub(crate) fn is_scripting_disabled(settings: &CppEnvironmentSettingsObject) -> bool {
    // SAFETY: The settings object is live.
    unsafe { web_html_is_scripting_disabled(settings.as_ptr()) }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#module-type-allowed
pub(crate) fn module_type_allowed(module_type: &Utf16String, realm: Gc<Realm>) -> bool {
    // 1. If moduleType is not "javascript-or-wasm", "css", "json", or "text", then return false.
    if module_type != "javascript-or-wasm" && module_type != "css" && module_type != "json" && module_type != "text" {
        return false;
    }

    // 2. If moduleType is "css" and the CSSStyleSheet interface is not exposed in settings's realm, then return false.
    if module_type == "css" && !css_style_sheet_is_exposed(realm) {
        return false;
    }

    // 3. Return true.
    true
}

/// prepare_to_run_script(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_prepare_to_run_script(settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>) {
    let vm = Vm::of_this_thread();
    prepare_to_run_script(vm, &CppEnvironmentSettingsObject::from_lent(settings));
}

/// clean_up_after_running_script(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_clean_up_after_running_script(settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>) {
    let vm = Vm::of_this_thread();
    clean_up_after_running_script(vm, &CppEnvironmentSettingsObject::from_lent(settings));
}

/// prepare_to_run_a_callback(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_prepare_to_run_a_callback(settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>) {
    let vm = Vm::of_this_thread();
    prepare_to_run_a_callback(vm, &CppEnvironmentSettingsObject::from_lent(settings));
}

/// clean_up_after_running_a_callback(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_clean_up_after_running_a_callback(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let vm = Vm::of_this_thread();
    clean_up_after_running_a_callback(vm, &CppEnvironmentSettingsObject::from_lent(settings));
}

/// incumbent_settings_object(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_incumbent_settings_object() -> *mut c_void {
    let vm = Vm::of_this_thread();
    incumbent_settings_object(vm).as_ptr()
}

/// entry_settings_object(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_entry_settings_object() -> *mut c_void {
    let vm = Vm::of_this_thread();
    entry_settings_object(vm).as_ptr()
}

/// current_settings_object(), for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_current_settings_object() -> *mut c_void {
    let vm = Vm::of_this_thread();
    current_settings_object(vm).as_ptr()
}

/// What creating a new JavaScript realm asks C++ for a browsing context, with the customizations that C++ passed: the
/// WindowProxy that it creates before the global object is created, and the WindowProxy that is the global this
/// binding. These bindings create the exotic object of either in the new realm if it has none yet.
pub type NewRealmCreateWindowProxyCallback = unsafe extern "C" fn(customizations: *mut c_void) -> NonNull<c_void>;
pub type NewRealmGlobalThisWindowProxyCallback = unsafe extern "C" fn(customizations: *mut c_void) -> NonNull<c_void>;

/// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-new-javascript-realm
///
/// NB: agent is given as whether its agent cluster's cross-origin isolation mode is "none", which is all these steps read
///     of it, and is the agent of the current thread. The customizations are given as the Bindings::Wrappable that the
///     global object wraps and, for a browsing context, the callbacks that create its WindowProxy before the global
///     object exists and give the WindowProxy that is the global this binding. The realm execution context is returned
///     in a new RealmExecutionContext cell, which the caller keeps alive.
///
/// # Safety
///
/// `global` must be the start of the cell of a live Bindings::Wrappable, and the callbacks must return a live
/// WindowProxy.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_create_a_new_javascript_realm(
    cross_origin_isolation_mode_is_none: bool,
    global: NonNull<c_void>,
    customizations: *mut c_void,
    create_window_proxy: Option<NewRealmCreateWindowProxyCallback>,
    global_this_window_proxy: Option<NewRealmGlobalThisWindowProxyCallback>,
) -> NonNull<c_void> {
    let vm = Vm::of_this_thread();
    let cell = REALM_EXECUTION_CONTEXT_CLASS.allocate(vm, |_| RealmExecutionContext {
        context: OwnedExecutionContext::create(0, 0, 0),
    });
    let new_context = &*cell.context;

    let create_global_object = |realm: Gc<Realm>| -> Gc<Object> {
        if let Some(create_window_proxy) = create_window_proxy {
            // SAFETY: The realm is live, C++ passed the callback with its customizations, and it returns a live
            //         WindowProxy.
            unsafe { ensure_window_proxy_object(vm, create_window_proxy(customizations), realm) };
        }
        // SAFETY: The realm is live, and the caller guarantees that the global is.
        let wrapper = unsafe { create_wrapper(vm, realm, global) };
        // NB: Until the bindings remember the global object wrapper for its realm, which waits for C++ to set up the
        //     realm's [[HostDefined]], the realm is reachable only through the realm execution context, which the GC
        //     does not see once it is off the execution context stack, and the wrapper keeps the realm alive through
        //     its shape. The agent keeps the wrapper alive until then.
        agent_data(vm)
            .global_object_wrappers_of_realms_being_set_up
            .borrow_mut(vm)
            .push(wrapper);
        wrapper
    };
    let create_global_this_value = |realm: Gc<Realm>| -> Gc<Object> {
        let global_this_window_proxy = global_this_window_proxy.expect("the global this binding is a WindowProxy");
        // SAFETY: The realm is live, C++ passed the callback with its customizations, and it returns a live
        //         WindowProxy.
        unsafe { ensure_window_proxy_object(vm, global_this_window_proxy(customizations), realm) }
    };

    // 1. Perform InitializeHostDefinedRealm() with the provided customizations for creating the global object and the
    //    global this binding.
    // 2. Let realm execution context be the running JavaScript execution context.
    // OPTIMIZATION: Fold step 5 into SetDefaultGlobalBindings. Deleting SharedArrayBuffer afterwards would shift
    //               the slots of subsequent global properties and make the JIT treat untouched globals as assigned.
    let shared_array_buffer = if cross_origin_isolation_mode_is_none {
        SharedArrayBufferBinding::Hidden
    } else {
        SharedArrayBufferBinding::Exposed
    };
    Realm::initialize_host_defined_realm_in(
        vm,
        new_context,
        Some(&create_global_object),
        global_this_window_proxy
            .is_some()
            .then_some(&create_global_this_value as &dyn Fn(Gc<Realm>) -> Gc<Object>),
        shared_array_buffer,
    )
    .must();

    // 3. Remove realm execution context from the JavaScript execution context stack.
    assert_eq!(vm.pop_execution_context(), NonNull::from(new_context));

    // 4. Let realm be realm execution context's Realm component.
    // 5. If agent's agent cluster's cross-origin isolation mode is "none":
    //    1. Let global be realm's global object.
    //    2. Let status be ! global.[[Delete]]("SharedArrayBuffer").
    //    3. Assert: status is true.
    // NB: No author script runs between installing the default bindings and this deletion, and the host does
    //     not use the binding during initialization. Omitting it in step 1 leaves the same own properties in
    //     the same order. The intrinsic remains available to WebAssembly.

    // 6. Return realm execution context.
    cell.as_non_null().cast()
}

/// Sets the [[HostDefined]] field of the realm of the realm execution context, a new RealmExecutionContext cell, to
/// the host defined data, a Bindings::HostDefined, and makes the world of the realm remember its global object.
///
/// # Safety
///
/// `realm_execution_context` must be a live RealmExecutionContext cell, and `host_defined` a live cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_set_host_defined_of_new_realm(
    realm_execution_context: NonNull<c_void>,
    host_defined: NonNull<c_void>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let realm = unsafe { realm_of_cell(realm_execution_context) };
    // SAFETY: Guaranteed by the caller.
    unsafe { realm.set_host_defined(Some(host_defined)) };
    remember_global_object_wrapper(vm, realm);
    register_realm_of_world(vm, realm, realm_execution_context);
}

/// The Bindings::Wrappable that the global object of the realm of the realm execution context, a RealmExecutionContext
/// cell, wraps.
///
/// # Safety
///
/// `realm_execution_context` must be a live RealmExecutionContext cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_global_of_realm_execution_context(
    realm_execution_context: NonNull<c_void>,
) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let global_object = unsafe { realm_of_cell(realm_execution_context) }.global_object();
    wrappable_of(&global_object).expect("the global object of a realm of LibWeb wraps a global")
}

/// Sets up the web interfaces of a window in the realm of the realm execution context, a RealmExecutionContext cell
/// from create_a_new_javascript_realm(), whose global object is a wrapper of the window, and gives the global object
/// the internals property if C++ created an Internals object for the window, and the chrome property in the Chrome
/// navigator compatibility mode, in the main world of a process that hosts no pages of an extension.
///
/// # Safety
///
/// `realm_execution_context` must be a live RealmExecutionContext cell whose realm has its host defined data, and
/// `internals` null or the cell of a live Internals object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_initialize_window_web_interfaces(
    realm_execution_context: NonNull<c_void>,
    internals: Option<NonNull<c_void>>,
    process_hosts_extension_pages: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let realm = unsafe { realm_of_cell(realm_execution_context) };
    crate::bindings::intrinsics::initialize_window_global_object(Vm::of_this_thread(), realm);
    // The pages of an extension and its content scripts get the extension API's chrome object instead.
    if !process_hosts_extension_pages
        && crate::bindings::realm_data::wrapper_world_of(Vm::of_this_thread(), realm).is_main_world()
        && crate::bindings::interface::navigator_compatibility_mode_is(
            crate::bindings::interface::NavigatorCompatibilityMode::Chrome,
        )
    {
        crate::html::chrome_object::define_chrome_property(realm);
    }
    if let Some(internals) = internals {
        // SAFETY: Guaranteed by the caller.
        unsafe { crate::internals::internals::define_internals_property(realm, internals) };
    }
}

/// The [[HostDefined]] field of the realm of the realm execution context, a RealmExecutionContext cell: the
/// Web::Bindings::HostDefined that LibWeb set, or null if it set none yet.
///
/// # Safety
///
/// `realm_execution_context` must be a live RealmExecutionContext cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_host_defined_of_realm_execution_context(
    realm_execution_context: NonNull<c_void>,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let realm = unsafe { realm_of_cell(realm_execution_context) };
    realm
        .host_defined()
        .map_or(core::ptr::null_mut(), |host_defined| host_defined.as_ptr())
}

/// Pushes the realm execution context, a RealmExecutionContext cell, onto the execution context stack.
///
/// # Safety
///
/// `realm_execution_context` must be a live RealmExecutionContext cell, which the caller keeps alive until it pops the
/// context off the stack again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_push_realm_execution_context(realm_execution_context: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    Vm::of_this_thread().push_execution_context(unsafe { realm_execution_context_of_cell(realm_execution_context) });
}

/// Stops the script that runs in the agent of the current thread for good, as when its worker is terminated.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_request_interrupt_of_surrounding_agent() {
    Vm::of_this_thread().request_interrupt();
}

/// Drops the hints that the JavaScript engine keeps for every thread of the process to compile scripts.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_clear_javascript_jit_hints() {
    libjs_rust::api::clear_jit_hints();
}

/// Has the JavaScript engine of every thread of the process look up the system time zone again.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_clear_javascript_system_time_zone_cache() {
    libjs_rust::api::clear_system_time_zone_cache();
}

/// Sets whether the errors of the agent of the current thread keep long stack traces, for a debugger that lists their
/// frames. What script can observe stays the same.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_set_keeps_long_stack_traces_of_surrounding_agent(keeps_long_stack_traces: bool) {
    Vm::of_this_thread().set_keeps_long_stack_traces(keeps_long_stack_traces);
}
