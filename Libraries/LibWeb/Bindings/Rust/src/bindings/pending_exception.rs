/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pending exception: the JavaScript value that script threw under a call that C++ made, which stays here until the
//! bindings throw it again, reject a promise with it or report it.
//!
//! C++ never holds the value. A step of C++ that called script which threw only learns that an exception is pending,
//! as the WebIDL::PendingJavaScriptException arm of a WebIDL::Exception, and hands that arm up to its caller as it would
//! any exception, until it reaches the bindings, which take the value back from here. The thread has one slot, as
//! script runs on one thread at a time and an exception is pending only while the C++ steps that it ends unwind. Every
//! C++ step that does not hand the exception up discards it (WebIDL::discard_exception()), so the slot is empty
//! whenever a new exception becomes pending, and one never outlives the call that it ends.

use core::cell::OnceCell;
use core::mem::ManuallyDrop;

use libjs_rust::api::{GcRefCell, PropertyKey, Root, ThrowCompletionOr, Value, Vm};

use crate::bindings::{CallContext, WebIdlResult};

thread_local! {
    // NB: The root lives as long as the VM of the thread, which keeps its roots until it goes away.
    static PENDING_EXCEPTION: OnceCell<ManuallyDrop<Root<'static, GcRefCell<Vec<Value>>>>> = const { OnceCell::new() };
}

fn with_slot<R>(steps: impl FnOnce(&'static Vm, &GcRefCell<Vec<Value>>) -> R) -> R {
    let vm = Vm::of_this_thread();
    PENDING_EXCEPTION.with(|slot| {
        let root = slot.get_or_init(|| ManuallyDrop::new(Root::new(vm, GcRefCell::new(Vec::new()))));
        steps(vm, root.get())
    })
}

/// Makes the value that script threw the pending exception, for C++ to hand up as a WebIDL::PendingJavaScriptException.
/// No other exception may be pending.
pub(crate) fn set_pending_exception(exception: Value) {
    with_slot(|vm, slot| {
        let mut slot = slot.borrow_mut(vm);
        assert!(slot.is_empty(), "a JavaScript exception is already pending");
        slot.push(exception);
    });
}

/// Takes the pending exception, which there must be.
pub(crate) fn take_pending_exception() -> Value {
    with_slot(|vm, slot| slot.borrow_mut(vm).pop()).expect("a JavaScript exception is pending")
}

/// The pending exception, which stays pending.
pub(crate) fn pending_exception() -> Value {
    with_slot(|_, slot| slot.borrow().last().copied()).expect("a JavaScript exception is pending")
}

/// Takes the pending exception, for C++ code that throws it as a completion, as the generated C++ bindings do.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_take_pending_exception() -> u64 {
    take_pending_exception().to_raw()
}

/// Makes the value that script threw under a call that C++ made the pending exception, for C++ steps that then hand it
/// up as a WebIDL::PendingJavaScriptException.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_set_pending_exception(exception: u64) {
    // SAFETY: C++ passes a live value that script threw.
    set_pending_exception(unsafe { Value::from_raw(exception) });
}

/// Discards the pending exception, for C++ steps that do not hand it up.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_discard_pending_exception() {
    take_pending_exception();
}

/// The message of the pending exception, a raw AK::Utf16String that C++ takes over, for logging it: the message
/// property of an object that has one, or else the value as a string. Reading it runs no script.
#[unsafe(no_mangle)]
pub extern "C" fn web_bindings_pending_exception_message() -> usize {
    let vm = Vm::of_this_thread();
    let exception = pending_exception();
    if exception.is_object() {
        let object = exception.as_object();
        let message_key = PropertyKey::from_utf8("message");
        // NB: The traps of a proxy would run script, so a proxy is read as a string instead.
        if !object.is_proxy_object()
            && let Ok(true) = object.has_own_property(vm, &message_key)
        {
            return object
                .get_without_side_effects(vm, &message_key)
                .to_utf16_string_without_side_effects()
                .into_raw();
        }
    }
    exception.to_utf16_string_without_side_effects().into_raw()
}

/// Whether the steps that a Rust export runs for C++ completed normally. Otherwise, what they threw, thrown in the realm
/// of the call, becomes the pending exception.
pub(crate) fn completed_normally<T>(cx: &CallContext, result: WebIdlResult<T>) -> bool {
    match result {
        Ok(_) => true,
        Err(exception) => {
            set_pending_exception(exception.throw(cx).value());
            false
        }
    }
}

/// The same for steps that throw a JavaScript value.
pub(crate) fn completed_without_throwing<T>(result: ThrowCompletionOr<T>) -> bool {
    match result {
        Ok(_) => true,
        Err(throw) => {
            set_pending_exception(throw.value());
            false
        }
    }
}
