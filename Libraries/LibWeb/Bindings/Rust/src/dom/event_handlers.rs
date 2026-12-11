/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Getting the current value of the event handler,
//! https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler, which
//! compiles an event handler whose value is an internal raw uncompiled handler into a function, and the callback of the
//! listener that activating an event handler adds,
//! https://html.spec.whatwg.org/multipage/webappapis.html#activate-an-event-handler. The event handler map stays in
//! LibWeb's C++ EventTarget, which finds the event handlers in it and hands an uncompiled one over to be compiled here.
//!
//! The event handlers that script of a wrapper world other than the main one gets and sets through the event handler
//! IDL attributes are of that world: they are in an event handler map of the event target for that world, apart from
//! the main world's, so that script of one world never gets a handler function of another world, which would give it
//! the global of that world. Each world's event handler runs on dispatch, through a listener of its own. Content
//! attributes only set the main world's event handlers.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{
    EcmascriptFunctionObject, Environment, ErrorKind, FunctionKind, Gc, Object, Realm, ScriptOrModule, Value, Vm,
    compile_dynamic_function, new_object_environment,
};

use crate::bindings::callback::{CallbackFunction, create_callback_type};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::report_an_exception_to_global_object;
use crate::bindings::realm_data::{WrapperWorld, wrapper_world_of};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::dom::event_handler_processing::{
    create_event_handler_listener_function, create_other_world_event_handler_listener_function,
};
use crate::html::environments::realm_execution_context;

/// An event handler whose value is an internal raw uncompiled handler, as LibWeb's C++ code writes it where it finds
/// one while getting the current value of an event handler: the event target whose event handler map has it, the
/// HTML::EventHandler, and the raw word of its name, the key of the map. DOM::UncompiledEventHandler in
/// DOM/EventTarget.h has the same layout.
#[repr(C)]
pub(crate) struct UncompiledEventHandler {
    event_target: *mut c_void,
    event_handler: *mut c_void,
    name: usize,
}

impl UncompiledEventHandler {
    /// No event handler, which LibWeb overwrites with the uncompiled handler it finds.
    pub(crate) const fn none() -> Self {
        Self {
            event_target: core::ptr::null_mut(),
            event_handler: core::ptr::null_mut(),
            name: 0,
        }
    }

    /// Whether LibWeb wrote an uncompiled handler.
    #[inline(always)]
    pub(crate) fn is_some(&self) -> bool {
        !self.event_handler.is_null()
    }
}

unsafe extern "C" {
    /// Steps 3.1 to 3.6 of getting the current value of the event handler: writes element (null if there is none),
    /// document, form owner (null if there is none), each as the event target it is, settings object, and body, an
    /// AK::Utf16String that the event handler lends, and returns false if scripting is disabled for document.
    fn web_dom_uncompiled_event_handler(
        uncompiled_handler: &UncompiledEventHandler,
        element: *mut *mut c_void,
        document: *mut *mut c_void,
        form_owner: *mut *mut c_void,
        settings_object: *mut *mut c_void,
        body: *mut usize,
    ) -> bool;

    /// Sets the value of the HTML::EventHandler to the WebIDL::CallbackType, or to null.
    fn web_dom_set_event_handler_value(event_handler: *mut c_void, value: *mut c_void);
}

/// The result of getting the current value of an event handler, given what LibWeb found while getting it: the callback,
/// a WebIDL::CallbackType, which is null if the value is null or an internal raw uncompiled handler, and the
/// uncompiled handler that LibWeb writes for the latter.
#[inline(always)]
pub(crate) fn current_value_of_event_handler(
    vm: &Vm,
    callback: *mut c_void,
    uncompiled_handler: &UncompiledEventHandler,
) -> Option<CallbackFunction> {
    if !callback.is_null() {
        // SAFETY: LibWeb returns a live WebIDL::CallbackType.
        return Some(unsafe { CallbackFunction::from_raw(callback) });
    }
    if !uncompiled_handler.is_some() {
        return None;
    }
    compile_event_handler(vm, uncompiled_handler)
}

/// The value of an event handler IDL attribute, the object of the current value of the event handler, or null, given
/// what LibWeb found while getting the current value, as current_value_of_event_handler() takes it.
#[inline(always)]
pub(crate) fn event_handler_idl_attribute_value(
    vm: &Vm,
    callback: *mut c_void,
    uncompiled_handler: &UncompiledEventHandler,
) -> Value {
    current_value_of_event_handler(vm, callback, uncompiled_handler)
        .map_or(Value::NULL, |callback| Value::from_object(callback.callback_object()))
}

/// The wrapper world of the running script if it is a world other than the main one, which has event handlers of its
/// own. None in the main world.
#[inline(always)]
pub(crate) fn other_world_of_running_script(vm: &Vm) -> Option<WrapperWorld> {
    let realm = vm
        .current_realm()
        .expect("an event handler IDL attribute is used in a realm");
    let world = wrapper_world_of(vm, realm);
    if world.is_main_world() {
        return None;
    }
    Some(world)
}

/// The value of an event handler IDL attribute for script of a wrapper world other than the main one, given the
/// callback, a WebIDL::CallbackType of an event handler of that world, or null.
#[cold]
#[inline(never)]
pub(crate) fn other_world_event_handler_idl_attribute_value(callback: *mut c_void) -> Value {
    if callback.is_null() {
        return Value::NULL;
    }
    // SAFETY: LibWeb returns a live WebIDL::CallbackType.
    Value::from_object(unsafe { CallbackFunction::from_raw(callback) }.callback_object())
}

/// Step 3 of getting the current value of the event handler, for the event handler, whose value is an internal raw
/// uncompiled handler, and step 4, which returns the value that step 3 sets.
/// https://html.spec.whatwg.org/multipage/webappapis.html#getting-the-current-value-of-the-event-handler
#[cold]
#[inline(never)]
pub(crate) fn compile_event_handler(vm: &Vm, uncompiled_handler: &UncompiledEventHandler) -> Option<CallbackFunction> {
    let event_handler = uncompiled_handler.event_handler;
    // NB: Reporting a syntax error runs script, which can remove the event handler from the map, so the name is taken
    //     with a reference of its own.
    // SAFETY: LibWeb writes the raw word of the key of the map, a live fly string.
    let name = unsafe { Utf16FlyString::from_raw_borrowed(uncompiled_handler.name) };

    // 3. If eventHandler's value is an internal raw uncompiled handler, then:
    //    1. If eventTarget is an element, then let element be eventTarget, and document be element's node document.
    //       Otherwise, eventTarget is a Window object, let element be null, and document be eventTarget's associated
    //       Document.
    //    2. If scripting is disabled for document, then return null.
    //    3. Let body be the uncompiled script body in eventHandler's value.
    //    FIXME: 4. Let location be the location where the script body originated, as given by eventHandler's value.
    //    5. If element is not null and element has a form owner, let form owner be that form owner. Otherwise, let form
    //       owner be null.
    //    6. Let settings object be the relevant settings object of document.
    let mut element = core::ptr::null_mut();
    let mut document = core::ptr::null_mut();
    let mut form_owner = core::ptr::null_mut();
    let mut settings_object = core::ptr::null_mut();
    let mut body = 0;
    // SAFETY: LibWeb wrote a live uncompiled handler, and the out parameters outlive the call.
    if !unsafe {
        web_dom_uncompiled_event_handler(
            uncompiled_handler,
            &raw mut element,
            &raw mut document,
            &raw mut form_owner,
            &raw mut settings_object,
            &raw mut body,
        )
    } {
        return None;
    }
    // SAFETY: LibWeb writes the body that the live event handler lends, which is taken with a reference of its own.
    let body = unsafe { Utf16String::from_raw_borrowed(body) };
    // SAFETY: LibWeb writes the live relevant settings object of document.
    let settings_object = unsafe { CppEnvironmentSettingsObject::from_raw(settings_object) };
    let element = NonNull::new(element);
    let document = NonNull::new(document).expect("an event handler of an element or a Window has a document");
    let form_owner = NonNull::new(form_owner);

    // sourceText
    //  -> If name is onerror and eventTarget is a Window object
    //         The string formed by concatenating "function ", name, "(event, source, lineno, colno, error) {", U+000A
    //         LF, body, U+000A LF, and "}".
    //  -> Otherwise
    //         The string formed by concatenating "function ", name, "(event) {", U+000A LF, body, U+000A LF, and "}".
    // ParameterList
    //  -> If name is onerror and eventTarget is a Window object
    //         Let the function have five arguments, named event, source, lineno, colno, and error.
    //  -> Otherwise
    //         Let the function have a single argument called event.
    // NB: The name of the event handler is that of its event type, which the function's name prefixes with "on".
    let name = name.to_utf16();
    let is_window_onerror = element.is_none() && name.iter().copied().eq("error".encode_utf16());
    let parameters = if is_window_onerror {
        "event, source, lineno, colno, error"
    } else {
        "event"
    };
    let body = body.to_utf16();
    let mut source_text = Vec::with_capacity(name.len() + parameters.len() + body.len() + 20);
    source_text.extend("function on".encode_utf16());
    source_text.extend_from_slice(&name);
    source_text.push(u16::from(b'('));
    source_text.extend(parameters.encode_utf16());
    source_text.extend(") {\n".encode_utf16());
    source_text.extend_from_slice(&body);
    source_text.extend("\n}".encode_utf16());
    let source_text = Utf16String::from_utf16(&source_text);
    let parameters = parameters.encode_utf16().collect::<Vec<u16>>();
    let compiled_function = compile_dynamic_function(vm, &source_text, &parameters, &body, FunctionKind::Normal);

    // 7. If body is not parsable as FunctionBody or if parsing detects an early error, then follow these substeps:
    let function_data = match compiled_function {
        Ok(function_data) => function_data,
        Err(parser_error) => {
            // 1. Set eventHandler's value to null.
            // SAFETY: The event handler is live, as the stack keeps it.
            unsafe { web_dom_set_event_handler_value(event_handler, core::ptr::null_mut()) };

            // 2. Let syntaxError be a new SyntaxError exception associated with settings object's realm which
            //    describes the error while parsing. It should be based on location, where the script body originated.
            // FIXME: Base the error on location.
            let realm = settings_object.realm();
            let syntax_error =
                ErrorKind::SyntaxError.create(vm, realm, Utf16String::from_utf8(&parser_error.to_string()));

            // 3. Report an exception with syntaxError for settings object's global object.
            report_an_exception_to_global_object(realm, Value::from_object(syntax_error.upcast::<Object>()));

            // 4. Return null.
            return None;
        }
    };

    // 8. Push settings object's realm execution context onto the JavaScript execution context stack; it is now the
    //    running JavaScript execution context.
    let realm_execution_context = realm_execution_context(&settings_object);
    vm.push_execution_context(realm_execution_context);

    // 9. Let function be the result of calling OrdinaryFunctionCreate, with arguments:
    //    functionPrototype
    //        %Function.prototype%
    //    sourceText
    //        The string defined above.
    //    ParameterList
    //        The list defined above.
    //    body
    //        The result of parsing body above.
    //    thisMode
    //        non-lexical-this
    //    scope
    //        1. Let realm be settings object's realm.
    let realm = settings_object.realm();
    with_call_context(vm, realm, |cx| {
        //        2. Let scope be realm.[[GlobalEnv]].
        let mut scope: Gc<Environment> = realm.global_environment().upcast();

        //        3. If eventHandler is an element's event handler, then set scope to NewObjectEnvironment(document, true,
        //           scope).
        //           (Otherwise, eventHandler is a Window object's event handler.)
        if element.is_some() {
            scope = new_object_environment_of(cx, document, scope);
        }

        //        4. If form owner is not null, then set scope to NewObjectEnvironment(form owner, true, scope).
        if let Some(form_owner) = form_owner {
            scope = new_object_environment_of(cx, form_owner, scope);
        }

        //        5. If element is not null, then set scope to NewObjectEnvironment(element, true, scope).
        if let Some(element) = element {
            scope = new_object_environment_of(cx, element, scope);
        }

        //        6. Return scope.

        //    PrivateEnvironment
        //        null
        let function = EcmascriptFunctionObject::create_from_function_data(vm, realm, function_data, Some(scope), None);

        // 10. Remove settings object's realm execution context from the JavaScript execution context stack.
        assert_eq!(
            vm.running_execution_context(),
            Some(realm_execution_context),
            "the realm execution context of the settings object is running"
        );
        vm.pop_execution_context();

        // 11. Set function.[[ScriptOrModule]] to null.
        function.set_script_or_module(ScriptOrModule::Empty);

        // 12. Set eventHandler's value to the result of creating a Web IDL EventHandler callback function object whose
        //     object reference is function and whose callback context is settings object.
        // FIXME: Update this comment once the ShadowRealm proposal is merged to pass realm.
        let callback = CallbackFunction::create(vm, function.upcast(), &settings_object);
        // SAFETY: The event handler and the callback are live.
        unsafe { web_dom_set_event_handler_value(event_handler, callback.as_ptr()) };

        // 4. Return eventHandler's value.
        Some(callback)
    })
}

/// NewObjectEnvironment(object, true, scope), where object is the wrapper of the event target in the realm of the call
/// context.
fn new_object_environment_of(
    cx: &BrandedCallContext<'_>,
    event_target: NonNull<c_void>,
    scope: Gc<Environment>,
) -> Gc<Environment> {
    // SAFETY: LibWeb writes live event targets, which are Bindings::GCAllocatedWrappables.
    let object = unsafe { wrap_wrappable(cx, event_target) };
    new_object_environment(cx.vm(), object, true, Some(scope)).upcast()
}

/// The callback of the listener that step 4 of activating an event handler creates, for C++: a WebIDL::CallbackType of
/// a new function in the associated realm of the event handler's value if that is a callback, and otherwise in the
/// realm of the settings object. For an event handler of `other_world`, a wrapper world other than the main one, whose
/// value is a callback of that world, the function runs the event handler processing algorithm with the event handler
/// of that world.
/// https://html.spec.whatwg.org/multipage/webappapis.html#activate-an-event-handler
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_create_event_handler_listener_callback(
    event_handler_value: *mut c_void,
    settings_object: *mut c_void,
    other_world: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    if !other_world.is_null() {
        // SAFETY: LibWeb passes a live WebIDL::CallbackType for an event handler of a world other than the main one.
        let realm = unsafe { CallbackFunction::from_raw(event_handler_value) }.associated_realm();
        let function = create_other_world_event_handler_listener_function(vm, realm);
        return create_callback_type(vm, function.upcast(), &settings_object_of_realm(vm, realm));
    }
    let realm: Gc<Realm> = if event_handler_value.is_null() {
        // SAFETY: LibWeb passes a live settings object where the value is not a callback.
        unsafe { CppEnvironmentSettingsObject::from_raw(settings_object) }.realm()
    } else {
        // SAFETY: LibWeb passes a live WebIDL::CallbackType.
        unsafe { CallbackFunction::from_raw(event_handler_value) }.associated_realm()
    };

    // 4. Let callback be the result of creating a Web IDL EventListener instance representing a reference to a
    //    function of one argument that executes the steps of the event handler processing algorithm, given
    //    eventTarget, name, and its argument.
    //    The EventListener's callback context can be arbitrary; it does not impact the steps of the event handler
    //    processing algorithm. [DOM]
    let function = create_event_handler_listener_function(vm, realm);

    // NB: The callback context is the settings object of the realm.
    create_callback_type(vm, function.upcast(), &settings_object_of_realm(vm, realm))
}
