/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The window's chrome object, which pages expect of a browser whose User-Agent says Chrome.

use libjs_rust::api::{
    DEFAULT_ATTRIBUTES, ErrorKind, Gc, Object, PropertyKey, RawNativeFunction, RawNativeFunctionPointer, Realm,
    ThrowCompletionOr, Value, Vm,
};

use crate::bindings::Exception;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::{NavigatorCompatibilityMode, navigator_compatibility_mode_is};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::world::with_call_context;
use crate::bindings::world_boundary::web_native;
use crate::html::exception_reporting::report_exception_to_console;
use crate::navigation_timing::performance_navigation_timing::NavigationTimingType;
use crate::navigation_timing::performance_timing::PerformanceTiming;

unsafe extern "C" {
    /// Whether the process hosts the pages of an extension.
    safe fn web_extensions_process_hosts_extension_pages() -> bool;
}

const INSTALL_STATE_NOT_INSTALLED: &str = "not_installed";
const RUNNING_STATE_CANNOT_RUN: &str = "cannot_run";

fn plain_object(vm: &Vm, realm: Gc<Realm>, properties: &[(&str, Value)]) -> Gc<Object> {
    let object = Object::create(vm, realm, Some(realm.object_prototype()));
    for (name, value) in properties {
        object.define_direct_property(vm, &PropertyKey::from_utf8(name), *value, DEFAULT_ATTRIBUTES);
    }
    object
}

fn function(vm: &Vm, realm: Gc<Realm>, name: &str, steps: RawNativeFunctionPointer) -> Value {
    Value::from_object(RawNativeFunction::create(
        vm,
        steps,
        0,
        &PropertyKey::from_utf8(name),
        Some(realm),
        None,
        None,
    ))
}

fn current_window(vm: &Vm) -> Option<(Gc<Realm>, CppWindow)> {
    let realm = vm.current_realm()?;
    Some((realm, window_from_global_object(realm.global_object())?))
}

struct NavigationFacts {
    navigation_start: f64,
    response_start: f64,
    dom_content_loaded_event_end: f64,
    load_event_end: f64,
    navigation_type: NavigationTimingType,
    next_hop_protocol: String,
    is_secure_transport: bool,
}

fn navigation_facts(realm: Gc<Realm>, window: CppWindow) -> NavigationFacts {
    with_call_context(Vm::of_this_thread(), realm, |cx| {
        let timing = PerformanceTiming::new(window.clone());
        let milliseconds = |result: crate::bindings::WebIdlResult<u64>| result.map_or(0.0, |value| value as f64);
        let entry = window.associated_document().navigation_timing_entry();
        NavigationFacts {
            navigation_start: milliseconds(timing.navigation_start(cx)),
            response_start: milliseconds(timing.response_start(cx)),
            dom_content_loaded_event_end: milliseconds(timing.dom_content_loaded_event_end(cx)),
            load_event_end: milliseconds(timing.load_event_end(cx)),
            navigation_type: entry
                .as_ref()
                .and_then(|entry| entry.r#type(cx).ok())
                .unwrap_or(NavigationTimingType::Navigate),
            next_hop_protocol: entry
                .as_ref()
                .and_then(|entry| entry.next_hop_protocol(cx).ok())
                .map(|protocol| String::from_utf8_lossy(protocol.as_bytes()).into_owned())
                .unwrap_or_default(),
            is_secure_transport: window.associated_document().url().scheme() == "https",
        }
    })
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the steps of a native function return a completion, whether or not they can throw"
)]
fn load_times(vm: &Vm) -> ThrowCompletionOr<Value> {
    let Some((realm, window)) = current_window(vm) else {
        return Ok(Value::UNDEFINED);
    };
    let facts = navigation_facts(realm, window);
    let seconds = |milliseconds: f64| Value::from_f64(milliseconds / 1000.0);
    // FIXME: Report a navigation from a link or a form as "LinkClicked" or "FormSubmitted", and with tran 0 in csi().
    let navigation_type = match facts.navigation_type {
        NavigationTimingType::Reload => "Reload",
        NavigationTimingType::BackForward => "BackForward",
        NavigationTimingType::Navigate => "Other",
    };
    let connection_protocol = if facts.next_hop_protocol.is_empty() {
        "unknown"
    } else {
        facts.next_hop_protocol.as_str()
    };
    // Only a TLS connection negotiates its protocol, with ALPN.
    let negotiated = facts.is_secure_transport && !facts.next_hop_protocol.is_empty();
    let negotiated_protocol = if negotiated { connection_protocol } else { "unknown" };
    let fetched_via_spdy = matches!(connection_protocol, "h2" | "h3");
    // FIXME: Report the times of the first paint, rather than 0.
    let object = plain_object(
        vm,
        realm,
        &[
            ("requestTime", seconds(facts.navigation_start)),
            ("startLoadTime", seconds(facts.navigation_start)),
            ("commitLoadTime", seconds(facts.response_start)),
            ("finishDocumentLoadTime", seconds(facts.dom_content_loaded_event_end)),
            ("finishLoadTime", seconds(facts.load_event_end)),
            ("firstPaintTime", Value::from_f64(0.0)),
            ("firstPaintAfterLoadTime", Value::from_f64(0.0)),
            ("navigationType", Value::from_utf8(vm, navigation_type)),
            (
                "wasFetchedViaSpdy",
                if fetched_via_spdy { Value::TRUE } else { Value::FALSE },
            ),
            ("wasNpnNegotiated", if negotiated { Value::TRUE } else { Value::FALSE }),
            ("npnNegotiatedProtocol", Value::from_utf8(vm, negotiated_protocol)),
            ("wasAlternateProtocolAvailable", Value::FALSE),
            ("connectionInfo", Value::from_utf8(vm, connection_protocol)),
        ],
    );
    Ok(Value::from_object(object))
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the steps of a native function return a completion, whether or not they can throw"
)]
fn csi(vm: &Vm) -> ThrowCompletionOr<Value> {
    let Some((realm, window)) = current_window(vm) else {
        return Ok(Value::UNDEFINED);
    };
    let facts = navigation_facts(realm, window);
    let transition = match facts.navigation_type {
        NavigationTimingType::Reload => 16,
        NavigationTimingType::BackForward => 6,
        NavigationTimingType::Navigate => 15,
    };
    let page_time = relevant_settings_object(realm.global_object()).current_high_resolution_time();
    let object = plain_object(
        vm,
        realm,
        &[
            ("startE", Value::from_f64(facts.navigation_start)),
            ("onloadT", Value::from_f64(facts.dom_content_loaded_event_end)),
            ("pageT", Value::from_f64(page_time)),
            ("tran", Value::from_f64(f64::from(transition))),
        ],
    );
    Ok(Value::from_object(object))
}

fn throw_invocation_error<T>(vm: &Vm, signature: &str) -> ThrowCompletionOr<T> {
    vm.throw_completion_with_message(
        ErrorKind::TypeError,
        format!("Error in invocation of app.{signature}: "),
    )
}

fn check_no_arguments(vm: &Vm, name: &str) -> ThrowCompletionOr<()> {
    if vm.argument_count() == 0 {
        return Ok(());
    }
    throw_invocation_error(vm, &format!("{name}()"))
}

fn get_details(vm: &Vm) -> ThrowCompletionOr<Value> {
    check_no_arguments(vm, "getDetails")?;
    Ok(Value::NULL)
}

fn get_is_installed(vm: &Vm) -> ThrowCompletionOr<Value> {
    check_no_arguments(vm, "getIsInstalled")?;
    Ok(Value::FALSE)
}

fn running_state(vm: &Vm) -> ThrowCompletionOr<Value> {
    check_no_arguments(vm, "runningState")?;
    Ok(Value::from_utf8(vm, RUNNING_STATE_CANNOT_RUN))
}

fn install_state(vm: &Vm) -> ThrowCompletionOr<Value> {
    let callback = vm.argument(0);
    if vm.argument_count() > 1 || !(callback.is_undefined() || callback.is_null() || callback.is_function()) {
        return throw_invocation_error(vm, "installState(optional function callback)");
    }
    let Some(realm) = vm.current_realm() else {
        return Ok(Value::UNDEFINED);
    };
    if !callback.is_function() {
        return Ok(Value::UNDEFINED);
    }
    let callback = CallbackFunction::from_js(vm, callback)?;
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::DOMManipulation,
        callback,
        |vm, callback| {
            let state = Value::from_utf8(vm, INSTALL_STATE_NOT_INSTALLED);
            // An exception of the callback goes to the console only, with no error event.
            if let Err(Exception::Thrown(error)) = callback.invoke_detached(vm, (), (state,)) {
                report_exception_to_console(vm, error.value(), callback.callback_realm(), false);
            }
        },
    );
    Ok(Value::UNDEFINED)
}

fn app_object(vm: &Vm, realm: Gc<Realm>) -> Gc<Object> {
    let install_states = plain_object(
        vm,
        realm,
        &[
            ("DISABLED", Value::from_utf8(vm, "disabled")),
            ("INSTALLED", Value::from_utf8(vm, "installed")),
            ("NOT_INSTALLED", Value::from_utf8(vm, INSTALL_STATE_NOT_INSTALLED)),
        ],
    );
    let running_states = plain_object(
        vm,
        realm,
        &[
            ("CANNOT_RUN", Value::from_utf8(vm, RUNNING_STATE_CANNOT_RUN)),
            ("READY_TO_RUN", Value::from_utf8(vm, "ready_to_run")),
            ("RUNNING", Value::from_utf8(vm, "running")),
        ],
    );
    plain_object(
        vm,
        realm,
        &[
            ("isInstalled", Value::FALSE),
            (
                "getDetails",
                function(vm, realm, "getDetails", web_native!(get_details)),
            ),
            (
                "getIsInstalled",
                function(vm, realm, "getIsInstalled", web_native!(get_is_installed)),
            ),
            (
                "installState",
                function(vm, realm, "installState", web_native!(install_state)),
            ),
            (
                "runningState",
                function(vm, realm, "runningState", web_native!(running_state)),
            ),
            ("InstallState", Value::from_object(install_states)),
            ("RunningState", Value::from_object(running_states)),
        ],
    )
}

/// Whether the global object of the realm, a window, has a chrome property.
pub(crate) fn realm_has_chrome_object(vm: &Vm, realm: Gc<Realm>) -> bool {
    // The pages of an extension and its content scripts get the extension API's chrome object instead.
    !web_extensions_process_hosts_extension_pages()
        && wrapper_world_of(vm, realm).has_what_the_main_world_starts_with()
        && navigator_compatibility_mode_is(NavigatorCompatibilityMode::Chrome)
}

/// The chrome object of the realm, for the first lookup of the property that holds it.
pub(crate) fn make_chrome_object(vm: &Vm, realm: Gc<Realm>) -> Value {
    Value::from_object(plain_object(
        vm,
        realm,
        &[
            ("loadTimes", function(vm, realm, "", web_native!(load_times))),
            ("csi", function(vm, realm, "", web_native!(csi))),
            ("app", Value::from_object(app_object(vm, realm))),
        ],
    ))
}
