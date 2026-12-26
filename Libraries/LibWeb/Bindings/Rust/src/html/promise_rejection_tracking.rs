/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The tracking of unhandled promise rejections: HostPromiseRejectionTracker, and notifying about rejected promises,
//! which fires the unhandledrejection and rejectionhandled events,
//! https://html.spec.whatwg.org/multipage/webappapis.html#unhandled-promise-rejections

use ak::Utf16String;
use libjs_rust::api::{Gc, GcWeak, Promise, Realm, RejectionOperation, ScriptOrModule, Value, Vm, wrappable_of};

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::Ref;
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::realm_data::{PendingRejection, RealmData, realm_data};
use crate::dom::event::EventInit;
use crate::html::environments::realm_execution_context;
use crate::html::exception_reporting::{ExceptionLocation, report_exception_at};
use crate::html::microtask_queue::did_reject_promise_without_handler;
use crate::html::promise_rejection_event::{PromiseRejectionEvent, PromiseRejectionEventInit};

/// The realm of a settings object, which has the rejected promises lists of the settings object in its data.
fn realm_of_settings_object(settings_object: &CppEnvironmentSettingsObject) -> Gc<Realm> {
    // SAFETY: The settings object owns its live realm execution context.
    unsafe { realm_execution_context(settings_object).as_ref() }
        .realm()
        .expect("the realm execution context of a settings object has a realm")
}

/// The global object of the realm, the EventTarget that LibWeb implements it with.
fn global_event_target(realm: Gc<Realm>) -> CppEventTarget {
    let global_object = realm.global_object();
    let global = wrappable_of(&global_object).expect("a global object wraps its global");
    // SAFETY: The global of a global object is a live EventTarget, which starts at the wrappable.
    unsafe { CppEventTarget::from_raw(global.as_ptr()) }
}

/// The PromiseRejectionEvent with the type, whose promise attribute is the promise and whose reason attribute is the
/// value of its [[PromiseResult]] internal slot.
/// NB: The event is dispatched only to the listeners of the wrapper world of the realm of the promise. The global's
///     lists have the promises of every world, as the realm of a world other than the main one has the settings object
///     of the window's principal realm, but script of another world must not see what a promise was rejected with.
fn create_promise_rejection_event(
    vm: &Vm,
    realm: Gc<Realm>,
    event_name: &str,
    cancelable: bool,
    promise: Gc<Promise>,
) -> Ref<PromiseRejectionEvent> {
    let event = PromiseRejectionEvent::create(
        vm,
        realm,
        &Utf16String::from_utf8(event_name),
        PromiseRejectionEventInit {
            parent: EventInit {
                bubbles: false,
                cancelable,
                composed: false,
            },
            promise: Value::from_object(promise).into(),
            reason: Some(promise.result().into()),
        },
    );
    event.set_for_world_of(promise.shape().realm());
    event
}

/// HostPromiseRejectionTracker(promise, operation), https://html.spec.whatwg.org/multipage/webappapis.html#the-hostpromiserejectiontracker-implementation
pub(crate) fn host_promise_rejection_tracker(vm: &Vm, promise: Gc<Promise>, operation: RejectionOperation) {
    // NB: Nothing reports what an aborted script left behind.
    if vm.interrupt_requested() {
        return;
    }

    // 1. Let script be the running script.
    //    The running script is the script in the [[HostDefined]] field in the ScriptOrModule component of the running
    //    JavaScript execution context.
    let running_execution_context = vm
        .running_execution_context()
        .expect("a promise is rejected or handled with an execution context running");
    // SAFETY: The running execution context is live.
    let script_or_module = unsafe { running_execution_context.as_ref() }.script_or_module();

    // 2. If script is a classic script and script's muted errors is true, then return.
    // NB: The code that is running tells whether that is so, since a built-in function that it calls to reject or handle
    //     the promise has an execution context with no script.
    // AD-HOC: The spec returns for either operation. But a promise that such a script handles right away would then
    //         still count as unhandled, so for "handle", only the rejectionhandled event is left out.
    let script_has_muted_errors = vm.is_running_code_with_muted_errors();
    if script_has_muted_errors && operation == RejectionOperation::Reject {
        return;
    }

    // 3. Let settingsObject be the current settings object.
    // 4. If script is not null, then set settings object to script's settings object.
    // NB: A script's settings object is the settings object of its record's realm.
    let script_realm = match script_or_module {
        ScriptOrModule::Script(script) if script.host_defined().is_some() => script.realm(),
        ScriptOrModule::Module(module) if module.host_defined().is_some() => module.realm(),
        _ => vm.current_realm().expect("a promise is rejected or handled in a realm"),
    };
    let settings_object = settings_object_of_realm(vm, script_realm);

    // 5. Let global be settingsObject's global object.
    // NB: The lists of the global are in the data of the realm of its settings object.
    let realm = realm_of_settings_object(&settings_object);
    let data = realm_data(vm, realm);

    match operation {
        // 6. If operation is "reject",
        RejectionOperation::Reject => {
            // 1. Append promise to global's about-to-be-notified rejected promises list.
            let location = if realm != script_realm {
                vm.innermost_source_range()
                    .map(|range| Box::new((range.filename().clone(), range.start.line, range.start.column)))
            } else {
                None
            };
            data.about_to_be_notified_rejected_promises
                .borrow_mut(vm)
                .push(PendingRejection { promise, location });
            did_reject_promise_without_handler(vm);
        }
        // 7. If operation is "handle",
        RejectionOperation::Handle => {
            // 1. If global's about-to-be-notified rejected promises list contains promise, then remove promise from
            //    that list and return.
            {
                let mut list = data.about_to_be_notified_rejected_promises.borrow_mut(vm);
                if let Some(index) = list.iter().position(|entry| entry.promise == promise) {
                    list.remove(index);
                    return;
                }
            }

            // 3. Remove promise from global's outstanding rejected promises weak set.
            // 2. If global's outstanding rejected promises weak set does not contain promise, then return.
            // NB: This is done out of order, since removing the promise finds whether the set contains it.
            {
                let mut weak_set = data.outstanding_rejected_promises_weak_set.borrow_mut();
                let Some(index) = weak_set
                    .iter()
                    .position(|promise_in_set| promise_in_set.get() == Some(promise))
                else {
                    return;
                };
                weak_set.remove(index);
            }
            if script_has_muted_errors {
                return;
            }

            // 4. Queue a global task on the DOM manipulation task source given global to fire an event named
            //    rejectionhandled at global, using PromiseRejectionEvent, with the promise attribute initialized to
            //    promise, and the reason attribute initialized to the value of promise's [[PromiseResult]] internal
            //    slot.
            queue_a_global_task(
                vm,
                realm.global_object(),
                TaskSource::DOMManipulation,
                (realm, promise),
                |vm, (realm, promise)| {
                    let event = create_promise_rejection_event(vm, realm, "rejectionhandled", false, promise);
                    global_event_target(realm).dispatch_event(event);
                },
            );
        }
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#notify-about-rejected-promises
#[cfg_attr(
    ladybird_gc_lints,
    expect(
        gc_container_on_stack,
        reason = "the list moves right into the captures of the task, which keep it alive"
    )
)]
fn notify_about_rejected_promises(vm: &Vm, realm: Gc<Realm>) {
    // NB: A realm without data never had a promise rejected.
    let Some(data) = realm.embedder_data::<RealmData>() else {
        return;
    };

    // 1. Let list be a copy of settings object's about-to-be-notified rejected promises list.
    // 3. Clear settings object's about-to-be-notified rejected promises list.
    let list = core::mem::take(&mut *data.about_to_be_notified_rejected_promises.borrow_mut(vm));

    // 2. If list is empty, return.
    if list.is_empty() {
        return;
    }

    // 4. Let global be settings object's global object.
    // 5. Queue a global task on the DOM manipulation task source given global to run the following substep:
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::DOMManipulation,
        (realm, list),
        fire_unhandled_rejection_events,
    );
}

/// The substep of the task that notifying about rejected promises queues.
#[cfg_attr(
    ladybird_gc_lints,
    expect(
        gc_container_on_stack,
        reason = "the captures of the running task keep the list alive"
    )
)]
fn fire_unhandled_rejection_events(vm: &Vm, (realm, list): (Gc<Realm>, Vec<PendingRejection>)) {
    let data = realm_data(vm, realm);

    // NB: The weak set drops the promises that died once here, rather than each time a promise is added to it.
    data.outstanding_rejected_promises_weak_set
        .borrow_mut()
        .retain(|promise_in_set| promise_in_set.get().is_some());

    // 1. For each promise p in list:
    for PendingRejection { promise, location } in list {
        // 1. If p's [[PromiseIsHandled]] internal slot is true, continue to the next iteration of the loop.
        if promise.is_handled() {
            continue;
        }

        // 2. Let notHandled be the result of firing an event named unhandledrejection at global, using
        //    PromiseRejectionEvent, with the cancelable attribute initialized to true, the promise attribute
        //    initialized to p, and the reason attribute initialized to the value of p's [[PromiseResult]] internal
        //    slot.
        let event = create_promise_rejection_event(vm, realm, "unhandledrejection", true, promise);
        let not_handled = global_event_target(realm).dispatch_event(event);

        // 3. If notHandled is false, then the promise rejection is handled. Otherwise, the promise rejection is not
        //    handled.

        // 4. If p's [[PromiseIsHandled]] internal slot is false, add p to settings object's outstanding rejected
        //    promises weak set.
        if !promise.is_handled() {
            data.outstanding_rejected_promises_weak_set
                .borrow_mut()
                .push(GcWeak::new(vm.heap(), promise));
        }

        // This algorithm results in promise rejections being marked as handled or not handled. These concepts
        // parallel handled and not handled script errors. If a rejection is still not handled after this, then the
        // rejection may be reported to a developer console.
        if not_handled {
            let location = location.as_deref().map(|(filename, line, column)| ExceptionLocation {
                filename,
                line: *line,
                column: *column,
                is_parse_error: false,
            });
            report_exception_at(vm, promise.result(), realm, true, location);
        }
    }
}

/// Notifies about rejected promises given the global object of the settings object, for the microtask checkpoint
/// that C++ runs this from for each settings object of the event loop in turn.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_notify_about_rejected_promises_of_settings_object(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);
    notify_about_rejected_promises(vm, realm_of_settings_object(&settings_object));
}
