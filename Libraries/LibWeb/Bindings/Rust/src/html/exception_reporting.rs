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
use libjs_rust::api::{
    CompactTraceback, Error, ErrorKind, Gc, JSObject, Object, Realm, ScriptOrModule, Utf16View, Value, Vm,
    escape_for_terminal, object_from_abi, utf16_formatted,
};

use crate::bindings::CallContext;
use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::is_dedicated_worker_global_scope;
use crate::bindings::interface::{Ref, wrap};
use crate::bindings::lent_string::LentUtf16String;
use crate::dom::event::EventInit;
use crate::html::error_event::{ErrorEvent, ErrorEventInit};
use crate::html::module_loading::web_html_script_settings_object;
use crate::webidl::dom_exception::DOMExceptionFields;

unsafe extern "C" {
    /// What reporting an exception reads of the HTML::Script: returns whether it is a classic script whose muted errors
    /// is true, and if the exception is its parse error, writes its filename, which the caller owns, and the position
    /// of the error if it has one. Otherwise the filename is null.
    fn web_html_script_error_reporting_details(
        script: *mut c_void,
        exception: u64,
        filename: &mut usize,
        has_position: &mut bool,
        line: &mut u32,
        column: &mut u32,
    ) -> bool;

    /// Sets the in error reporting mode of the global object, if it is a Window or a WorkerGlobalScope. When entering
    /// the mode, returns its EventTarget if it was not in the mode already, and null otherwise.
    fn web_html_set_in_error_reporting_mode(global_object: *mut c_void, enter: bool) -> *mut c_void;

    /// The error reporting steps of WebDriver BiDi, if a session is active, for an exception that is not handled, given
    /// the settings object of its realm.
    fn web_driver_bidi_error_reporting_steps(settings_object: *mut c_void, exception: u64);

    /// Reports the exception of the DedicatedWorkerGlobalScope to its page, which tells the Worker object of the
    /// worker. Lends the strings for the call.
    fn web_html_dedicated_worker_report_exception_to_page(
        global_object: *mut c_void,
        message: usize,
        filename: usize,
        lineno: u32,
        colno: u32,
    );
}

/// The attributes of an ErrorEvent that extracting error information gives,
/// https://html.spec.whatwg.org/multipage/webappapis.html#extract-error
pub(crate) struct ErrorInformation {
    pub(crate) message: Utf16String,
    pub(crate) filename: Utf16String,
    pub(crate) error: Value,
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
        ErrorEvent::create(vm, realm, &Utf16String::from_utf8(r#type), event_init)
    }
}

/// The name and the message of the object, if it is a DOMException.
fn dom_exception_fields(object: Gc<Object>) -> Option<DOMExceptionFields> {
    DOMExceptionFields::of_if_dom_exception(object)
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
            if let Some(fields) = dom_exception_fields(object) {
                break 'message prefix_with_name(fields.name, fields.message);
            }

            // NB: Whatever script threw must not get to run here, so stay away from the traps of a proxy. What is left
            //     is a module namespace object whose binding of that name is not initialized yet.
            let has_message =
                !object.is_proxy_object() && matches!(object.has_own_property(vm, &vm.names.message), Ok(true));
            if has_message {
                let message = object
                    .get_without_side_effects(vm, &vm.names.message)
                    .to_utf16_string_without_side_effects();
                if object.is::<Error>() {
                    let name = object.get_without_side_effects(vm, &vm.names.name);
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
        error: exception,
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
    // NB: Whatever comes out of an aborted script is no error of its own.
    if vm.interrupt_requested() {
        return;
    }

    let console = realm.intrinsics().console_object(vm).console();
    let in_promise_text = if in_promise { " (in promise)" } else { "" };

    if value.is_object() {
        let object = value.as_object();
        let name = object.get_without_side_effects(vm, &vm.names.name);
        let message = object.get_without_side_effects(vm, &vm.names.message);
        let dom_exception = dom_exception_fields(object);
        if name.is_accessor() || message.is_accessor() {
            // NB: The result is not going to be useful, let's just print the value. This affects DOMExceptions, for
            //     example.
            let text = match &dom_exception {
                Some(fields) => format!("{}: {}", utf8(&fields.name), utf8(&fields.message)),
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
                Some(fields) => (fields.name, fields.message),
                None => (
                    name.to_utf16_string_without_side_effects(),
                    message.to_utf16_string_without_side_effects(),
                ),
            };
            let stack = error_data.stack_string(CompactTraceback::Yes);
            ak::warnln!("{}", escape_for_terminal(&utf8(&stack)));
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

    if let Some(script) = script {
        let mut filename = 0;
        let mut has_position = false;
        let (mut line, mut column) = (0, 0);
        // SAFETY: The script and the exception are live, and the out parameters outlive the call.
        let muted_errors = unsafe {
            web_html_script_error_reporting_details(
                script.as_ptr(),
                exception.to_raw(),
                &mut filename,
                &mut has_position,
                &mut line,
                &mut column,
            )
        };

        // NB: A parse error is created before its script runs, so take its location from the script.
        if filename != 0 {
            // SAFETY: LibWeb hands over the filename.
            error_info.filename = unsafe { Utf16String::from_raw_owned(filename) };
            if has_position {
                error_info.lineno = line;
                error_info.colno = column;
            }
        }

        // 4. If script is a classic script and script's muted errors is true, then set errorInfo[error] to null,
        //    errorInfo[message] to "Script error.", errorInfo[filename] to the empty string, errorInfo[lineno] to
        //    0, and errorInfo[colno] to 0.
        if muted_errors {
            error_info.error = Value::NULL;
            error_info.message = Utf16String::from_utf8("Script error.");
            error_info.filename = Utf16String::default();
            error_info.lineno = 0;
            error_info.colno = 0;
        }
    }

    // 5. If omitError is true, then set errorInfo[error] to null.
    if omit_error == OmitError::Yes {
        error_info.error = Value::NULL;
    }

    // 6. If global is not in error reporting mode:
    // NB: WorkletGlobalScope's IDL interface does not inherit from EventTarget, so nothing can observe its in error
    //     reporting mode and only Window and WorkerGlobalScope keep one.
    // 1. Set global's in error reporting mode to true.
    // SAFETY: The global object is live.
    let event_target = unsafe { web_html_set_in_error_reporting_mode(global.as_ptr().cast(), true) };
    if !event_target.is_null() {
        // 2. If global implements EventTarget, then set notHandled to the result of firing an event named
        //    error at global, using ErrorEvent, with the cancelable attribute initialized to true, and
        //    additional attributes initialized according to errorInfo.
        let event = error_info.create_error_event(vm, realm, "error", true);
        // SAFETY: LibWeb returns the live EventTarget of the global object.
        not_handled = unsafe { CppEventTarget::from_raw(event_target) }.dispatch_event(event.event());

        // 3. Set global's in error reporting mode to false.
        // SAFETY: The global object is live.
        unsafe { web_html_set_in_error_reporting_mode(global.as_ptr().cast(), false) };
    }

    // 7. If notHandled is true:
    if not_handled {
        // https://w3c.github.io/webdriver-bidi/#event-log-entryAdded
        // NB: WebDriver BiDi defines error reporting steps for an error that is not handled.
        let settings_object = settings_object_of_realm(vm, realm);
        // SAFETY: The settings object and the exception are live.
        unsafe { web_driver_bidi_error_reporting_steps(settings_object.as_ptr(), exception.to_raw()) };

        // 1. Set errorInfo[error] to null.
        error_info.error = Value::NULL;

        // 2. If global implements DedicatedWorkerGlobalScope, queue a global task on the DOM manipulation
        //    task source with the global's associated Worker's relevant global object to run these steps:
        if is_dedicated_worker_global_scope(global) {
            // SAFETY: The global object is live, and the call borrows the strings.
            unsafe {
                web_html_dedicated_worker_report_exception_to_page(
                    global.as_ptr().cast(),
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
            report_exception_to_console(vm, exception, realm, false);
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
    // SAFETY: The script is live, and LibWeb returns its live settings object.
    let settings = unsafe { CppEnvironmentSettingsObject::from_raw(web_html_script_settings_object(script.as_ptr())) };
    report_an_exception(
        vm,
        settings.global_object(),
        exception,
        None,
        OmitError::No,
        Some(script),
    );
}

/// report_exception(), for C++: reports the exception of the realm, as the report the exception steps do.
///
/// # Safety
///
/// `realm` must be a live realm and `exception` a live value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_report_the_exception(realm: Gc<Realm>, exception: u64) {
    // SAFETY: The caller passes a live realm.
    let vm = unsafe { vm_of_cell(realm.as_ptr().cast()) };
    // SAFETY: The caller passes a live value.
    report_the_exception(vm, unsafe { Value::from_raw(exception) }, realm);
}

/// report_an_exception(), for C++: reports the exception for the global object.
///
/// # Safety
///
/// `global_object` must be a live global object and `exception` a live value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_report_an_exception(global_object: *mut JSObject, exception: u64) {
    // SAFETY: The caller passes a live global object.
    let global = unsafe { object_from_abi(global_object) };
    // SAFETY: The global object is live.
    let vm = unsafe { vm_of_cell(global.as_ptr().cast()) };
    // SAFETY: The caller passes a live value.
    report_an_exception(
        vm,
        global,
        unsafe { Value::from_raw(exception) },
        None,
        OmitError::No,
        None,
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
        error: Value::NULL,
        lineno,
        colno,
    };

    // 2. Set notHandled to the result of firing an event named error at workerObject, using ErrorEvent, with the
    //    cancelable attribute initialized to true, and additional attributes initialized according to errorInfo.
    let event = error_info.create_error_event(vm, realm, "error", true);
    // SAFETY: The caller passes the live EventTarget of the Worker object.
    let not_handled = unsafe { CppEventTarget::from_raw(worker) }.dispatch_event(event.event());

    // 3. If notHandled is true, then report exception for workerObject's relevant global object with omitError set
    //    to true.
    if not_handled {
        let wrapped_error = Value::from_object(wrap(&CallContext::new(vm, realm), event));
        error_info.error = wrapped_error;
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
