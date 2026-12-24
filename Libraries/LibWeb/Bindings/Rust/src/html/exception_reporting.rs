/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Reporting the exceptions that script throws, https://html.spec.whatwg.org/multipage/webappapis.html#runtime-script-errors,
//! to the global object that the error belongs to and to the developer console.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::NAMES;
use libjs_rust::api::{
    CompactTraceback, Error, ErrorKind, Gc, Object, Realm, ScriptOrModule, Utf16View, Value, Vm, escape_for_terminal,
    utf16_formatted, wrappable_of,
};

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::event_target::{CppEventTarget, current_high_resolution_time};
use crate::bindings::global_object::{
    is_dedicated_worker_global_scope, window_from_global_object, worker_global_scope_from_global_object,
};
use crate::bindings::interface::{Ref, wrap};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::world::{StoredValue, with_call_context};
use crate::dom::event::EventInit;
use crate::html::error_event::{ErrorEvent, ErrorEventInit};
use crate::html::fetching::settings_object_of_script;
use crate::html::scripts::javascript_state_of;
use crate::html::window_or_worker_global_scope::global_scope_objects;
use crate::webdriver::bidi::error_reporting_steps;
use crate::webidl::dom_exception::AnyDOMException;

unsafe extern "C" {
    /// Whether the HTML::Script is a classic script whose muted errors is true.
    pub(crate) fn web_html_script_has_muted_errors(script: *mut c_void) -> bool;

    /// The filename of the HTML::Script, as a string that the caller owns.
    fn web_html_script_filename(script: *mut c_void) -> usize;

    /// Sets the in error reporting mode of the global, the wrappable of a global object or null, if it is a Window or a
    /// WorkerGlobalScope. When entering the mode, returns its EventTarget if it was not in the mode already, and null
    /// otherwise.

    /// Reports the exception of the DedicatedWorkerGlobalScope to its page, which tells the Worker object of the
    /// worker. Lends the strings for the call.
    fn web_html_dedicated_worker_report_exception_to_page(
        global_scope: *mut c_void,
        message: usize,
        filename: usize,
        lineno: u32,
        colno: u32,
    );
}

/// The filename of the HTML::Script, which is live.
pub(crate) fn script_filename(script: NonNull<c_void>) -> Utf16String {
    // SAFETY: The script is live, and LibWeb hands over the filename.
    unsafe { Utf16String::from_raw_owned(web_html_script_filename(script.as_ptr())) }
}

/// The attributes of an ErrorEvent that extracting error information gives,
/// https://html.spec.whatwg.org/multipage/webappapis.html#extract-error
pub(crate) struct ErrorInformation {
    pub(crate) message: Utf16String,
    pub(crate) filename: Utf16String,
    pub(crate) error: StoredValue,
    pub(crate) lineno: u32,
    pub(crate) colno: u32,
}

impl ErrorInformation {
    /// A new trusted ErrorEvent in the realm, of the type, whose additional attributes are initialized according to
    /// the error information.
    pub(crate) fn create_error_event(
        &self,
        vm: &Vm,
        realm: Gc<Realm>,
        r#type: &str,
        cancelable: bool,
    ) -> Ref<ErrorEvent> {
        let event_init = ErrorEventInit {
            parent: EventInit {
                bubbles: false,
                cancelable,
                composed: false,
            },
            message: self.message.clone(),
            filename: UsvString::from_utf16_string(&self.filename),
            lineno: self.lineno,
            colno: self.colno,
            error: Some(self.error),
        };
        ErrorEvent::create(
            vm,
            current_high_resolution_time(realm),
            &Utf16String::from_utf8(r#type),
            event_init,
        )
    }
}

/// The value as AK's formatter of a JS::Value shows it.
fn formatted_utf16(value: Value) -> Utf16String {
    if value.is_empty() {
        return Utf16String::from_utf8("<empty>");
    }
    value.to_utf16_string_without_side_effects()
}

/// The string in UTF-8, for the terminal.
fn utf8(string: &Utf16String) -> String {
    Utf16View::of_string(string).to_utf8()
}

/// The value as AK's formatter of a JS::Value shows it, for the terminal.
fn formatted(value: Value) -> String {
    utf8(&formatted_utf16(value))
}

// https://html.spec.whatwg.org/multipage/webappapis.html#extract-error
pub(crate) fn extract_error_information(vm: &Vm, exception: Value) -> ErrorInformation {
    // 1. Let attributes be an empty map keyed by IDL attributes.
    // 2. Set attributes[error] to exception.
    // 3. Set attributes[message], attributes[filename], attributes[lineno], and attributes[colno] to
    //    implementation-defined values derived from exception.
    // NB: An Error's or a DOMException's message is prefixed with its name, as Error.prototype.toString() does.
    let prefix_with_name = |name: Utf16String, message: Utf16String| {
        if message.is_empty() {
            return name;
        }
        if name.is_empty() {
            return message;
        }
        utf16_formatted("{}: {}", &[&name, &message])
    };

    let message = 'message: {
        if exception.is_object() {
            let object = exception.as_object();

            // NB: A DOMException's name and message are accessors on its prototype.
            if let Some(dom_exception) = AnyDOMException::of_value(exception) {
                break 'message prefix_with_name(
                    dom_exception.name_string().clone(),
                    dom_exception.message_string().clone(),
                );
            }

            // NB: Whatever script threw must not get to run here, so stay away from the traps of a proxy. What is left
            //     is a module namespace object whose binding of that name is not initialized yet.
            let has_message =
                !object.is_proxy_object() && matches!(object.has_own_property(vm, &NAMES.message), Ok(true));
            if has_message {
                let message = object
                    .get_without_side_effects(vm, &NAMES.message)
                    .to_utf16_string_without_side_effects();
                if object.is::<Error>() {
                    let name = object.get_without_side_effects(vm, &NAMES.name);
                    if name.is_string() {
                        break 'message prefix_with_name(name.to_utf16_string_without_side_effects(), message);
                    }
                }
                break 'message message;
            }
        }

        utf16_formatted("Uncaught exception: {}", &[&formatted_utf16(exception)])
    };

    let mut attributes = ErrorInformation {
        message,
        filename: Utf16String::default(),
        error: exception.into(),
        lineno: 0,
        colno: 0,
    };

    // FIXME: This offset is relative to the javascript source. Other browsers appear to do it relative
    //        to the entire source document! Calculate that somehow.

    // NB: Take the throw site even when an Error's traceback gives the location, so the VM stops keeping it alive.
    let throw_site = vm.throw_site_of(exception);
    vm.forget_throw_site_of(exception);

    // NB: If we got an Error object, then try and extract the information from the location the object was made. Only
    //     the script-visible frames count, so the location does not change while a debugger is attached.
    if exception.is_object()
        && let Some(error_data) = exception.as_object().error_data()
    {
        for frame in error_data.script_visible_traceback() {
            let (filename, line, column) = frame.source_position();
            if line != 0 || column != 0 {
                attributes.filename = filename.to_utf16_string();
                attributes.lineno = line;
                attributes.colno = column;
                return attributes;
            }
        }
    }

    // NB: Otherwise, if a throw statement threw it, take the location from there. That includes an Error whose stack
    //     has no frames, as with Error.stackTraceLimit set to 0.
    if let Some(throw_site) = throw_site {
        attributes.filename = throw_site.filename().clone();
        attributes.lineno = throw_site.start.line;
        attributes.colno = throw_site.start.column;
    }
    // NB: Otherwise, we fall back to try and find the location of the invocation of the function itself.
    else if let Some(source_range) = vm.innermost_source_range() {
        attributes.filename = source_range.filename().clone();
        attributes.lineno = source_range.start.line;
        attributes.colno = source_range.start.column;
    }

    // 4. Return attributes.
    attributes
}

/// Reports the exception to the developer console of the realm, with its stack if it is an error.
pub(crate) fn report_exception_to_console(vm: &Vm, value: Value, realm: Gc<Realm>, in_promise: bool) {
    report_exception_at(vm, value, realm, in_promise, None);
}

pub(crate) struct ExceptionLocation<'a> {
    pub(crate) filename: &'a Utf16String,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) is_parse_error: bool,
}

pub(crate) fn report_exception_at(
    vm: &Vm,
    value: Value,
    realm: Gc<Realm>,
    in_promise: bool,
    location: Option<ExceptionLocation<'_>>,
) {
    // NB: Whatever comes out of an aborted script is no error of its own.
    if vm.interrupt_requested() {
        return;
    }

    let console = realm.intrinsics().console_object(vm).console();
    let in_promise_text = if in_promise { " (in promise)" } else { "" };

    if value.is_object() {
        let object = value.as_object();
        let name = object.get_without_side_effects(vm, &NAMES.name);
        let message = object.get_without_side_effects(vm, &NAMES.message);
        let dom_exception = AnyDOMException::of_value(value);
        if name.is_accessor() || message.is_accessor() {
            // NB: The result is not going to be useful, let's just print the value. This affects DOMExceptions, for
            //     example.
            let text = match &dom_exception {
                Some(exception) => format!(
                    "{}: {}",
                    utf8(exception.name_string()),
                    utf8(exception.message_string())
                ),
                None => formatted(value),
            };
            ak::warnln!(
                "\x1b[31;1mUnhandled JavaScript exception{in_promise_text}:\x1b[0m {}",
                escape_for_terminal(&text)
            );
        } else {
            let text = format!("[{}] {}", formatted(name), formatted(message));
            ak::warnln!(
                "\x1b[31;1mUnhandled JavaScript exception{in_promise_text}:\x1b[0m {}",
                escape_for_terminal(&text)
            );
        }
        if let Some(error_data) = object.error_data() {
            let (exception_name, exception_message) = match dom_exception {
                Some(exception) => (exception.name_string().clone(), exception.message_string().clone()),
                None => (
                    name.to_utf16_string_without_side_effects(),
                    message.to_utf16_string_without_side_effects(),
                ),
            };
            if let Some(location) = &location
                && (location.is_parse_error || error_data.traceback().is_empty())
            {
                ak::warnln!(
                    "    at {}:{}:{}",
                    escape_for_terminal(&utf8(location.filename)),
                    location.line,
                    location.column
                );
                console.report_exception_with_location(
                    vm,
                    Utf16View::of_string(&exception_name),
                    Utf16View::of_string(&exception_message),
                    Utf16View::of_string(location.filename),
                    location.line,
                    location.column,
                    in_promise,
                );
                return;
            }
            let stack = error_data.stack_string(CompactTraceback::Yes);
            ak::warnln!("{}", escape_for_terminal(&utf8(&stack)));
            let site = object
                .shape()
                .realm()
                .embedder_data::<crate::bindings::realm_data::RealmData>()
                .and_then(|data| data.extension_request_sites.get())
                .and_then(|sites| sites.weak_map_get(value.as_cell()))
                .filter(|site| site.is_object())
                .map(|site| site.as_object());
            let error_data = site.as_ref().and_then(|site| site.error_data()).unwrap_or(error_data);
            console.report_exception(
                Utf16View::of_string(&exception_name),
                Utf16View::of_string(&exception_message),
                error_data,
                in_promise,
            );
            return;
        }
    } else {
        ak::warnln!(
            "\x1b[31;1mUnhandled JavaScript exception{in_promise_text}:\x1b[0m {}",
            escape_for_terminal(&formatted(value))
        );
    }

    let message = value.to_utf16_string_without_side_effects();
    if let Some(location) = location {
        console.report_exception_with_location(
            vm,
            Utf16View::Ascii(b"Error"),
            Utf16View::of_string(&message),
            Utf16View::of_string(location.filename),
            location.line,
            location.column,
            in_promise,
        );
        return;
    }
    let error = ErrorKind::Error.create(vm, realm, message.clone());
    console.report_exception(
        Utf16View::Ascii(b"Error"),
        Utf16View::of_string(&message),
        error.error_data().expect("an Error has error data"),
        in_promise,
    );
}

/// Whether reporting an exception sets errorInfo[error] to null.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OmitError {
    No,
    Yes,
}

// https://html.spec.whatwg.org/multipage/webappapis.html#report-an-exception
pub(crate) fn report_an_exception(
    vm: &Vm,
    global: Gc<Object>,
    exception: Value,
    precomputed_error_info: Option<ErrorInformation>,
    omit_error: OmitError,
    mut script: Option<NonNull<c_void>>,
) {
    let realm = global.shape().realm();

    // NB: Whatever comes out of an aborted script is no error of its own.
    if vm.interrupt_requested() {
        return;
    }

    // 1. Let notHandled be true.
    let mut not_handled = true;

    // 2. Let errorInfo be the result of extracting error information from exception.
    // NB: An exception from a dedicated worker stays in the worker, so its Worker object's relevant global object
    //     reports it with the information the worker sent along with it.
    let has_precomputed_error_info = precomputed_error_info.is_some();
    let mut error_info = match precomputed_error_info {
        Some(error_info) => error_info,
        None => extract_error_information(vm, exception),
    };

    // 3. Let script be a script found in an implementation-defined way, or null. This should usually be the
    //    running script (most notably during run a classic script).
    // NB: The running script's execution context is gone by the time its error gets reported, so callers that know
    //     the script pass it in.
    if script.is_none() {
        script = match vm.get_active_script_or_module() {
            ScriptOrModule::Script(record) => record.host_defined(),
            ScriptOrModule::Module(record) => record.host_defined(),
            ScriptOrModule::Empty => None,
        };
    }

    let mut extension_parse_error = false;
    if let Some(script) = script {
        // NB: A parse error is created before its script runs, so take its location from the script.
        let state = javascript_state_of(script);
        if !state.parse_error().is_null() && state.parse_error().to_raw() == exception.to_raw() {
            error_info.filename = script_filename(script);
            if let Some((line, column)) = state.parse_error_position() {
                extension_parse_error =
                    Utf16View::of_string(&error_info.filename).starts_with(Utf16View::Ascii(b"moz-extension://"));
                error_info.lineno = line;
                error_info.colno = column;
            }
        }
        // SAFETY: The script is live.
        let muted_errors = unsafe { web_html_script_has_muted_errors(script.as_ptr()) };

        // 4. If script is a classic script and script's muted errors is true, then set errorInfo[error] to null,
        //    errorInfo[message] to "Script error.", errorInfo[filename] to the empty string, errorInfo[lineno] to
        //    0, and errorInfo[colno] to 0.
        if muted_errors {
            error_info.error = StoredValue::NULL;
            error_info.message = Utf16String::from_utf8("Script error.");
            error_info.filename = Utf16String::default();
            error_info.lineno = 0;
            error_info.colno = 0;
        }
    }

    // 5. If omitError is true, then set errorInfo[error] to null.
    if omit_error == OmitError::Yes {
        error_info.error = StoredValue::NULL;
    }

    // 6. If global is not in error reporting mode:
    // NB: WorkletGlobalScope's IDL interface does not inherit from EventTarget, so nothing can observe its in error
    //     reporting mode and only Window and WorkerGlobalScope keep one.
    let global_scope = match window_from_global_object(global) {
        Some(window) => Some(window.as_event_target()),
        None => worker_global_scope_from_global_object(global).map(|global_scope| global_scope.event_target().clone()),
    };
    let objects = global_scope
        .as_ref()
        .map(|_| global_scope_objects(vm, settings_object_of_realm(vm, realm).realm()));
    if let (Some(global_scope), Some(objects)) = (global_scope, objects)
        && !objects.in_error_reporting_mode.get()
    {
        // 1. Set global's in error reporting mode to true.
        objects.in_error_reporting_mode.set(true);

        // 2. If global implements EventTarget, then set notHandled to the result of firing an event named
        //    error at global, using ErrorEvent, with the cancelable attribute initialized to true, and
        //    additional attributes initialized according to errorInfo.
        let event = error_info.create_error_event(vm, realm, "error", true);
        // NB: The global is that of the realm of the script whose exception this is, and the event is dispatched only
        //     to the listeners of the wrapper world of that realm: script of another world must not see what that
        //     script threw, nor where.
        event.set_for_world_of(realm);
        not_handled = global_scope.dispatch_event(event);

        // 3. Set global's in error reporting mode to false.
        objects.in_error_reporting_mode.set(false);
    }

    // 7. If notHandled is true:
    if not_handled {
        // https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
        // NB: WebDriver BiDi defines error reporting steps for an error that is not handled.
        let settings_object = settings_object_of_realm(vm, realm);
        error_reporting_steps(vm, &settings_object, exception);

        // 1. Set errorInfo[error] to null.
        error_info.error = StoredValue::NULL;

        // 2. If global implements DedicatedWorkerGlobalScope, queue a global task on the DOM manipulation
        //    task source with the global's associated Worker's relevant global object to run these steps:
        if is_dedicated_worker_global_scope(global) {
            let global_scope = wrappable_of(&global).expect("a DedicatedWorkerGlobalScope has its object");
            // SAFETY: The global scope is live, and the call borrows the strings.
            unsafe {
                web_html_dedicated_worker_report_exception_to_page(
                    global_scope.as_ptr(),
                    error_info.message.raw_identity(),
                    error_info.filename.raw_identity(),
                    error_info.lineno,
                    error_info.colno,
                );
            }
        }
        // 3. Otherwise, the user agent may report exception to a developer console.
        else if has_precomputed_error_info {
            ak::warnln!(
                "\x1b[31;1mUnhandled JavaScript exception:\x1b[0m {}",
                escape_for_terminal(&utf8(&error_info.message))
            );
            ak::warnln!(
                "    at {}:{}:{}",
                escape_for_terminal(&utf8(&error_info.filename)),
                error_info.lineno,
                error_info.colno
            );
            realm
                .intrinsics()
                .console_object(vm)
                .console()
                .report_exception_with_location(
                    vm,
                    Utf16View::Ascii(b"Error"),
                    Utf16View::of_string(&error_info.message),
                    Utf16View::of_string(&error_info.filename),
                    error_info.lineno,
                    error_info.colno,
                    false,
                );
        } else {
            let location = (extension_parse_error
                || !crate::bindings::realm_data::wrapper_world_of(vm, realm).is_main_world())
            .then_some(ExceptionLocation {
                filename: &error_info.filename,
                line: error_info.lineno,
                column: error_info.colno,
                is_parse_error: extension_parse_error,
            });
            report_exception_at(vm, exception, realm, false, location);
        }
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#report-the-exception
pub(crate) fn report_the_exception(vm: &Vm, exception: Value, realm: Gc<Realm>) {
    report_exception_to_console(vm, exception, realm, false);
    if let Some(debugger) = vm.debugger() {
        debugger.did_finish_exception_propagation(exception);
    }
}

/// Reports the exception for the global object of the settings object of the HTML::Script, with the script as the
/// script that the error comes from.
pub(crate) fn report_an_exception_for_script(vm: &Vm, script: NonNull<c_void>, exception: Value) {
    let settings = settings_object_of_script(script);
    report_an_exception(
        vm,
        settings.global_object(),
        exception,
        None,
        OmitError::No,
        Some(script),
    );
}

/// Steps 2 and 3 of the task that report an exception queues for a dedicated worker's global object
/// (https://html.spec.whatwg.org/multipage/webappapis.html#report-an-exception), for C++: fires an error event at the
/// Worker object, and reports the exception for its relevant global object if that is not handled.
///
/// # Safety
///
/// `outside_settings` must be the live relevant settings object of the Worker object, and `worker` its live
/// EventTarget.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_fire_worker_error_event(
    outside_settings: *mut c_void,
    worker: *mut c_void,
    message: LentUtf16String<'_>,
    filename: LentUtf16String<'_>,
    lineno: u32,
    colno: u32,
) {
    // SAFETY: The caller passes the live settings object.
    let vm = unsafe { vm_of_cell(outside_settings) };
    // SAFETY: The caller passes the live settings object.
    let settings = unsafe { CppEnvironmentSettingsObject::from_raw(outside_settings) };
    let realm = settings.realm();
    let mut error_info = ErrorInformation {
        message: message.to_utf16_string(),
        filename: filename.to_utf16_string(),
        error: StoredValue::NULL,
        lineno,
        colno,
    };

    // 2. Set notHandled to the result of firing an event named error at workerObject, using ErrorEvent, with the
    //    cancelable attribute initialized to true, and additional attributes initialized according to errorInfo.
    let event = error_info.create_error_event(vm, realm, "error", true);
    // SAFETY: The caller passes the live EventTarget of the Worker object.
    let not_handled = unsafe { CppEventTarget::from_raw(worker) }.dispatch_event(event);

    // 3. If notHandled is true, then report exception for workerObject's relevant global object with omitError set
    //    to true.
    if not_handled {
        let wrapped_error = Value::from_object(with_call_context(vm, realm, |cx| wrap(cx, event)));
        error_info.error = wrapped_error.into();
        report_an_exception(
            vm,
            settings.global_object(),
            wrapped_error,
            Some(error_info),
            OmitError::Yes,
            None,
        );
    }
}

/// The file name, line number and column number of the innermost stack frame of the running script that has a source
/// location, for C++, which takes over the file name. Returns false if no script with a source location runs.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_innermost_source_location(filename: &mut usize, line: &mut u32, column: &mut u32) -> bool {
    let Some(source_range) = Vm::of_this_thread().innermost_source_range() else {
        return false;
    };
    *filename = source_range.filename().clone().into_raw();
    *line = source_range.start.line;
    *column = source_range.start.column;
    true
}
