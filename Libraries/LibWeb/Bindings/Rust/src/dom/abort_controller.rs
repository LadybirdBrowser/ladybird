/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::{Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext};
use crate::dom::abort_signal::AbortSignal;
use crate::fetch::fetch_method::deserialize_a_serialized_abort_reason;

#[derive(Trace)]
pub(crate) struct AbortController {
    signal: Ref<AbortSignal>,
}

impl Wrappable for AbortController {}

impl AbortController {
    // https://dom.spec.whatwg.org/#dom-abortcontroller-abortcontroller
    pub(crate) fn create(vm: &Vm) -> Ref<Self> {
        // 1. Let signal be a new AbortSignal object.
        let signal = AbortSignal::create(vm);

        // 2. Set this’s signal to signal.
        Self::of_signal(vm, signal)
    }

    pub(crate) fn of_signal(vm: &Vm, signal: Ref<AbortSignal>) -> Ref<Self> {
        allocate(vm, |_| Self { signal })
    }

    pub(crate) fn signal(&self) -> Ref<AbortSignal> {
        self.signal
    }

    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        Ok(Self::create(cx.vm()))
    }

    // https://dom.spec.whatwg.org/#dom-abortcontroller-signal
    pub(crate) fn get_signal(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AbortSignal>> {
        // The signal getter steps are to return this’s signal.
        Ok(self.signal)
    }

    // https://dom.spec.whatwg.org/#dom-abortcontroller-abort
    pub(crate) fn abort<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        reason: Option<world::Value<'w>>,
    ) -> WebIdlResult<()> {
        // The abort(reason) method steps are to signal abort on this with reason if it is given.
        self.signal_abort(cx, reason.map(world::Value::raw));
        Ok(())
    }

    // https://dom.spec.whatwg.org/#abortcontroller-signal-abort
    fn signal_abort(&self, cx: &BrandedCallContext<'_>, reason: Option<Value>) {
        // To signal abort on an AbortController controller with an optional reason, signal abort on controller’s signal with reason if it is given.
        self.signal.signal_abort(cx.vm(), reason, cx.realm());
    }
}

/// Creates an AbortController.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_abort_controller_create() -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(AbortController::create(vm))
}

/// Returns the controller’s signal.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_abort_controller_signal(controller: &InterfaceCell) -> *mut c_void {
    cell_into_abi(controller.object::<AbortController>().signal)
}

/// Signals abort on the controller with the result of deserialize a serialized abort reason given the serialized
/// abort reason, an HTML::IPCSerializationRecord or null, and the realm of the settings object. The caller runs it in an
/// execution context of the settings object.
///
/// # Safety
///
/// `abort_reason` must be null or a record that stays live and unchanged for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_abort_controller_abort_with_serialized_reason(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    controller: &InterfaceCell,
    abort_reason: *const c_void,
) {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    // SAFETY: Guaranteed by the caller.
    let reason = unsafe { deserialize_a_serialized_abort_reason(vm, realm, abort_reason) };
    let controller = controller.object::<AbortController>();
    with_call_context(vm, realm, |cx| controller.signal_abort(cx, Some(reason)));
}
