/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Event targets as the bindings of the members of EventTarget that are implemented in Rust hold them: the C++ object
//! behind a wrapper, found and checked without calling into C++ for any event target but a Window, and handed to
//! libweb_rust's entry points for the bindings, libweb_rust::dom::bindings.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{ErrorKind, ErrorType, Gc, Object, Realm, ThrowCompletionOr, Value, Vm, wrappable_of};
use libweb_rust::dom::bindings::{self as dom_bindings, EventTargetCell, OnMainThreadByContract};
use libweb_rust::dom::event_target::{EVENT_TARGET_IS_WINDOW, EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE};
use libweb_rust::html::window_proxy::WindowProxyCore;

use crate::bindings::conversions::window_proxy_from_object;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{SecurityCheckType, perform_a_security_check};
use crate::bindings::world::on_main_thread;
use crate::html::window_proxy::window_proxy_core;

/// An event target that a binding runs on, as the start of its cell.
///
/// NB: A DomEventTarget lives only on the stack, where the conservative scan recognizes the start of the target's cell
///     and keeps the target alive, as it does for a GC::Ref<DOM::EventTarget> in C++. Nothing that the collector does
///     not scan holds one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DomEventTarget(NonNull<EventTargetCell>);

impl DomEventTarget {
    #[inline(always)]
    pub(crate) fn cell(&self) -> &EventTargetCell {
        // SAFETY: A DomEventTarget holds a live event target, see above.
        unsafe { self.0.as_ref() }
    }

    /// The Window or WorkerGlobalScope that the Bindings::Wrappable is, if it is one.
    ///
    /// # Safety
    ///
    /// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
    pub(crate) unsafe fn global_scope_of_wrappable(vm: &Vm, wrappable: NonNull<c_void>) -> Option<Self> {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            dom_bindings::wrappable_as_event_target_with_flag(
                on_main_thread(vm),
                wrappable,
                EVENT_TARGET_IS_WINDOW | EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE,
            )
        }
        .map(Self)
    }

    /// Whether the event target has any of the EVENT_TARGET_* flags.
    #[inline(always)]
    pub(crate) fn has_flag(&self, flags: u8) -> bool {
        // SAFETY: A DomEventTarget lives only on the stack of the main thread.
        dom_bindings::event_target_has_flag(unsafe { OnMainThreadByContract::new() }, self.cell(), flags)
    }

    pub(crate) fn of_window(window: &CppWindow) -> Self {
        Self(window.non_null().cast())
    }

    /// The Window of the WindowProxy, if it has one in this process.
    pub(crate) fn window_of_window_proxy(window_proxy: &WindowProxyCore) -> Option<Self> {
        window_proxy.window().map(|window| Self(window.cast()))
    }

    /// The event target that the object wraps, if it is a wrapper of one.
    #[inline(always)]
    fn of_wrapper(object: &Object) -> Option<Self> {
        let wrappable = wrappable_of(object)?;
        // SAFETY: The wrappable slot of a platform object holds a live Bindings::Wrappable, which its wrapper keeps
        //         alive.
        let is_event_target = unsafe { dom_bindings::wrappable_is_event_target(wrappable) };
        is_event_target.then(|| Self(wrappable.cast()))
    }
}

/// The event target an operation of EventTarget runs on, if the this value is a wrapper of an event target or a
/// WindowProxy of a Window, with the realm of the this value. A nullish this value stands for the global object of the
/// current realm. https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_event_target(
    vm: &Vm,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomEventTarget, Gc<Realm>)> {
    let cx = on_main_thread(vm);
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if let Some(target) = DomEventTarget::of_wrapper(&object) {
            // NB: Of the event targets, only a Window is an object the security check checks.
            if dom_bindings::event_target_is_window(cx, target.cell()) {
                perform_a_security_check(vm, this_value, identifier, check_type)?;
            }
            return Ok((target, object.shape().realm()));
        }
    }
    this_is_no_event_target(vm, this_value, identifier, check_type)
}

/// The Window an attribute or an operation of Window runs on, if the this value is a wrapper of a Window or a
/// WindowProxy of one, which passes the security check, with the realm of the this value. A nullish this value stands
/// for the global object of the current realm. https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_window(
    vm: &Vm,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomEventTarget, Gc<Realm>)> {
    match window_of_this_value(vm, identifier, check_type)? {
        Some(window) => Ok(window),
        None => this_is_no_window(vm),
    }
}

/// As this_window(), but answers None where the this value is neither a wrapper of a Window nor a WindowProxy of one,
/// for the setter of a [LegacyLenientThis] attribute, which still throws where the security check does.
#[inline(always)]
pub(crate) fn window_of_this_value(
    vm: &Vm,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<Option<(DomEventTarget, Gc<Realm>)>> {
    let cx = on_main_thread(vm);
    let current_realm = vm.current_realm().expect("a native function runs in a realm");
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if let Some(target) = DomEventTarget::of_wrapper(&object)
            && dom_bindings::event_target_is_window(cx, target.cell())
        {
            let realm = object.shape().realm();
            // OPTIMIZATION: The relevant settings object of a Window of the current realm is the current settings
            //               object, whose origin is same origin-domain with itself, which the security check lets
            //               through without calling into C++.
            if realm != current_realm {
                perform_a_security_check(vm, this_value, identifier, check_type)?;
            }
            return Ok(Some((target, realm)));
        }
    }
    window_of_window_proxy(vm, this_value, identifier, check_type)
}

/// The global scope an attribute or an operation of a worker global interface runs on, if the this value is a wrapper
/// of an event target whose core has the flag of the interface, with the realm of the this value. A nullish this value
/// stands for the global object of the current realm. https://webidl.spec.whatwg.org/#implementation-check-an-object
#[inline(always)]
pub(crate) fn this_global_scope(vm: &Vm, flag: u8, interface: &str) -> ThrowCompletionOr<(DomEventTarget, Gc<Realm>)> {
    let cx = on_main_thread(vm);
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if let Some(target) = DomEventTarget::of_wrapper(&object)
            && dom_bindings::event_target_has_flag(cx, target.cell(), flag)
        {
            return Ok((target, object.shape().realm()));
        }
    }
    this_is_no_global_scope(vm, interface)
}

/// A Window, or the RemoteWindow, a C++ cell, that stands for a Window hosted by another process, which the members of
/// Window that cross-origin access allows run on.
///
/// NB: Like a DomEventTarget, it lives only on the stack, where the conservative scan keeps the cell alive.
#[derive(Clone, Copy)]
pub(crate) enum WindowOrRemoteWindow {
    Window(DomEventTarget),
    RemoteWindow(NonNull<c_void>),
}

impl WindowOrRemoteWindow {
    /// The value of the [[Window]] internal slot of the WindowProxy, if it has one.
    #[inline(always)]
    pub(crate) fn of_window_proxy(window_proxy: &WindowProxyCore) -> Option<Self> {
        if let Some(remote_window) = window_proxy.remote_window() {
            return Some(Self::RemoteWindow(remote_window));
        }
        DomEventTarget::window_of_window_proxy(window_proxy).map(Self::Window)
    }

    /// The Window that the object, a Window or a WindowProxy, stands for, if it is one.
    pub(crate) fn of_object(object: Gc<Object>) -> Option<Self> {
        if let Some(window_proxy) = window_proxy_from_object(object) {
            return Self::of_window_proxy(window_proxy_core(&window_proxy));
        }
        DomEventTarget::of_wrapper(&object)
            .filter(|target| target.has_flag(EVENT_TARGET_IS_WINDOW))
            .map(Self::Window)
    }

    /// The Window, or null, and the RemoteWindow, or null, as C++ takes them.
    #[inline(always)]
    pub(crate) fn to_abi(self) -> (*mut c_void, *mut c_void) {
        match self {
            Self::Window(window) => (
                core::ptr::from_ref(window.cell()).cast_mut().cast(),
                core::ptr::null_mut(),
            ),
            Self::RemoteWindow(remote_window) => (core::ptr::null_mut(), remote_window.as_ptr()),
        }
    }
}

/// As this_window(), but where the this value is a WindowProxy whose Window is hosted by another process, the
/// RemoteWindow that stands for it, with the current realm, for a member that cross-origin access allows.
#[inline(always)]
pub(crate) fn this_window_or_remote_window(
    vm: &Vm,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(WindowOrRemoteWindow, Gc<Realm>)> {
    let cx = on_main_thread(vm);
    let current_realm = vm.current_realm().expect("a native function runs in a realm");
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if let Some(target) = DomEventTarget::of_wrapper(&object)
            && dom_bindings::event_target_is_window(cx, target.cell())
        {
            let realm = object.shape().realm();
            // OPTIMIZATION: See window_of_this_value().
            if realm != current_realm {
                perform_a_security_check(vm, this_value, identifier, check_type)?;
            }
            return Ok((WindowOrRemoteWindow::Window(target), realm));
        }
    }
    window_or_remote_window_of_window_proxy(vm, this_value, current_realm, identifier, check_type)
}

#[cold]
#[inline(never)]
fn window_or_remote_window_of_window_proxy(
    vm: &Vm,
    this_value: Value,
    current_realm: Gc<Realm>,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(WindowOrRemoteWindow, Gc<Realm>)> {
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    if this_value.is_object()
        && let Some(window_proxy) = window_proxy_from_object(this_value.as_object())
    {
        match WindowOrRemoteWindow::of_window_proxy(window_proxy_core(&window_proxy)) {
            // NB: The steps run in the current realm on a RemoteWindow, as the realm of its Window is in another process.
            Some(remote_window @ WindowOrRemoteWindow::RemoteWindow(_)) => return Ok((remote_window, current_realm)),
            Some(window) => return Ok((window, window_proxy.wrapper().shape().realm())),
            None => {}
        }
    }
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Window"])
}

#[cold]
#[inline(never)]
fn this_is_no_global_scope(vm: &Vm, interface: &str) -> ThrowCompletionOr<(DomEventTarget, Gc<Realm>)> {
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&interface])
}

#[cold]
#[inline(never)]
fn window_of_window_proxy(
    vm: &Vm,
    this_value: Value,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<Option<(DomEventTarget, Gc<Realm>)>> {
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    if this_value.is_object()
        && let Some(window_proxy) = window_proxy_from_object(this_value.as_object())
    {
        let object = window_proxy.wrapper();
        if let Some(window) = DomEventTarget::window_of_window_proxy(window_proxy_core(&window_proxy)) {
            return Ok(Some((window, object.shape().realm())));
        }
    }
    Ok(None)
}

#[cold]
#[inline(never)]
fn this_is_no_window(vm: &Vm) -> ThrowCompletionOr<(DomEventTarget, Gc<Realm>)> {
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Window"])
}

#[cold]
#[inline(never)]
fn this_is_no_event_target(
    vm: &Vm,
    this_value: Value,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(DomEventTarget, Gc<Realm>)> {
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    if this_value.is_object()
        && let Some(window_proxy) = window_proxy_from_object(this_value.as_object())
    {
        let object = window_proxy.wrapper();
        if let Some(window) = DomEventTarget::window_of_window_proxy(window_proxy_core(&window_proxy)) {
            return Ok((window, object.shape().realm()));
        }
    }
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"EventTarget"])
}
