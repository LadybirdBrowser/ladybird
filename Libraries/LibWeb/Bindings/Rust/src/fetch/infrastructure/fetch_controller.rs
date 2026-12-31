/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::{Gc, Realm, Root, Trace, Value, Vm};

use crate::bindings::Exception;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::promise::{exception_value, pending_steps, run_pending_steps};
use crate::html::structured_serialize::cpp::IPCSerializationRecord;
use crate::html::structured_serialize::exports::structured_serialize_to_ipc_writer;

unsafe extern "C" {
    fn web_fetch_controller_create() -> *mut c_void;
    fn web_fetch_controller_terminate(controller: *mut c_void);
    fn web_fetch_controller_stop(controller: *mut c_void);
    fn web_fetch_controller_set_state_to_aborted(controller: *mut c_void) -> bool;
    fn web_fetch_controller_reset_serialized_abort_reason(controller: *mut c_void) -> *mut c_void;
    fn web_fetch_controller_stop_request(controller: *mut c_void);
    fn web_fetch_controller_has_report_timing_steps(controller: *mut c_void) -> bool;
    fn web_fetch_controller_set_stop_steps(
        controller: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
    fn web_fetch_controller_set_fetch_ended_steps(
        controller: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
    fn web_fetch_controller_report_timing(controller: *mut c_void, global_settings_object: *mut c_void);
    fn web_fetch_controller_response_arrived(controller: *mut c_void) -> bool;
    fn web_fetch_controller_did_read_body_to_end(controller: *mut c_void) -> bool;
    fn web_fetch_controller_let_go_of_request(controller: *mut c_void);
    fn web_fetch_controller_progress(controller: *mut c_void) -> FetchProgress;
    fn web_fetch_controller_retarget_for_sync_xhr(controller: *mut c_void);
}

/// How far the fetch of a controller has come, as bits.
#[derive(Clone, Copy)]
#[repr(transparent)]
struct FetchProgress(u8);

impl FetchProgress {
    const IS_ONGOING: u8 = 1 << 0;
    const HAS_STARTED_REQUEST: u8 = 1 << 1;
    const REQUIRES_NETWORK: u8 = 1 << 2;
    const WAITS_FOR_PRELOADED_RESPONSE: u8 = 1 << 3;

    const fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

/// https://fetch.spec.whatwg.org/#fetch-controller
#[derive(Clone, Trace)]
pub(crate) struct CppFetchController(CppCell);

impl PartialEq for CppFetchController {
    fn eq(&self, other: &Self) -> bool {
        self.as_ptr() == other.as_ptr()
    }
}

/// A fetch controller, which this does not keep alive.
#[derive(Clone, Trace)]
pub(crate) struct WeakCppFetchController(WeakCppCell);

impl WeakCppFetchController {
    pub(crate) fn new(vm: &Vm, controller: &CppFetchController) -> Self {
        Self(WeakCppCell::new(vm, &controller.0))
    }

    pub(crate) fn get(&self) -> Option<CppFetchController> {
        self.0.get().map(CppFetchController)
    }
}

impl CppFetchController {
    pub(crate) fn create() -> Self {
        // SAFETY: LibWeb returns a new, live fetch controller.
        Self(unsafe { CppCell::from_raw(web_fetch_controller_create()) })
    }

    pub(crate) fn from_lent(controller: &LentCppCell<cpp_class::FetchController>) -> Self {
        Self(CppCell::from_lent(controller))
    }

    /// # Safety
    ///
    /// `controller` must be a live fetch controller.
    pub(crate) unsafe fn from_raw(controller: *mut c_void) -> Self {
        // SAFETY: The caller passes a live fetch controller.
        Self(unsafe { CppCell::from_raw(controller) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://fetch.spec.whatwg.org/#fetch-controller-terminate
    pub(crate) fn terminate(&self) {
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_terminate(self.as_ptr()) };
    }

    /// Stops the fetch without a network error: none of its callbacks run from here on.
    pub(crate) fn stop(&self) {
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_stop(self.as_ptr()) };
    }

    /// https://fetch.spec.whatwg.org/#fetch-controller-abort, without an error.
    pub(crate) fn abort(&self, realm: Gc<Realm>) {
        self.abort_with_error(Vm::of_this_thread(), realm, None);
    }

    /// https://fetch.spec.whatwg.org/#fetch-controller-abort, which creates the fallback error in the realm.
    pub(crate) fn abort_with_error(&self, vm: &Vm, realm: Gc<Realm>, error: Option<Value>) {
        // 1. Set controller’s state to "aborted".
        // SAFETY: The fetch controller is live.
        if !unsafe { web_fetch_controller_set_state_to_aborted(self.as_ptr()) } {
            return;
        }

        // 2. Let fallbackError be an "AbortError" DOMException.
        // NB: The fallback error stays rooted while the error is serialized, which can allocate.
        let fallback_error = Root::new(
            vm,
            exception_value(vm, realm, Exception::dom("AbortError", "Fetch was aborted")),
        );

        // 3. Set error to fallbackError if it is not given.
        let error = error.unwrap_or_else(|| fallback_error.value());

        // 4. Let serializedError be StructuredSerialize(error). If that threw an exception, catch it, and let
        //    serializedError be StructuredSerialize(fallbackError).
        let serialized_error = match structured_serialize_to_ipc_writer(vm, error) {
            Ok(serialized_error) => serialized_error,
            Err(_) => {
                let Ok(serialized_error) = structured_serialize_to_ipc_writer(vm, fallback_error.value()) else {
                    unreachable!("a DOMException can be serialized");
                };
                serialized_error
            }
        };

        // 5. Set controller’s serialized abort reason to serializedError.
        // SAFETY: The fetch controller is live, and lends the record it now holds as its serialized abort reason.
        serialized_error.finish_ipc_record(unsafe {
            IPCSerializationRecord::from_raw(web_fetch_controller_reset_serialized_abort_reason(self.as_ptr()))
        });

        // NB: The controller stops its request once it is aborted.
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_stop_request(self.as_ptr()) };
    }

    /// Sets the steps to run, once, if the fetch is stopped.
    pub(crate) fn set_stop_steps<C: Trace + Clone + 'static>(&self, vm: &Vm, captures: C, steps: fn(&Vm, C)) {
        let cell = pending_steps(vm, captures, steps);
        // SAFETY: The fetch controller and the cell are live.
        unsafe { web_fetch_controller_set_stop_steps(self.as_ptr(), cell, run_pending_steps) };
    }

    /// Sets the steps to run, once, when the fetch engine is done with the fetch, if there is nothing left to stop.
    pub(crate) fn set_fetch_ended_steps<C: Trace + Clone + 'static>(&self, vm: &Vm, captures: C, steps: fn(&Vm, C)) {
        let cell = pending_steps(vm, captures, steps);
        // SAFETY: The fetch controller and the cell are live.
        unsafe { web_fetch_controller_set_fetch_ended_steps(self.as_ptr(), cell, run_pending_steps) };
    }

    pub(crate) fn has_report_timing_steps(&self) -> bool {
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_has_report_timing_steps(self.as_ptr()) }
    }

    /// https://fetch.spec.whatwg.org/#finalize-and-report-timing, given the relevant settings object of the global
    /// object.
    pub(crate) fn report_timing(&self, global_settings_object: &CppEnvironmentSettingsObject) {
        // SAFETY: The fetch controller and the settings object are live.
        unsafe { web_fetch_controller_report_timing(self.as_ptr(), global_settings_object.as_ptr()) };
    }

    /// Whether the response of the fetch has arrived, which may not have been processed yet.
    pub(crate) fn response_arrived(&self) -> bool {
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_response_arrived(self.as_ptr()) }
    }

    /// Tells the controller that all of the response's body was read. Returns whether the fetch engine is done as well.
    pub(crate) fn did_read_body_to_end(&self) -> bool {
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_did_read_body_to_end(self.as_ptr()) }
    }

    /// Lets go of the algorithms and of the body of the request of a fetch that the fetch engine is done with, and whose
    /// response was processed.
    pub(crate) fn let_go_of_request(&self) {
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_let_go_of_request(self.as_ptr()) };
    }

    fn progress(&self) -> FetchProgress {
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_progress(self.as_ptr()) }
    }

    /// Whether the controller's state is "ongoing", https://fetch.spec.whatwg.org/#fetch-controller-state
    pub(crate) fn is_ongoing(&self) -> bool {
        self.progress().has(FetchProgress::IS_ONGOING)
    }

    /// Whether RequestServer has the request of the fetch.
    pub(crate) fn has_started_request(&self) -> bool {
        self.progress().has(FetchProgress::HAS_STARTED_REQUEST)
    }

    /// Whether the fetch could not be answered from the cache.
    pub(crate) fn requires_network(&self) -> bool {
        self.progress().has(FetchProgress::REQUIRES_NETWORK)
    }

    /// Whether the fetch waits for the response of a preload whose entry it consumed.
    pub(crate) fn waits_for_preloaded_response(&self) -> bool {
        self.progress().has(FetchProgress::WAITS_FOR_PRELOADED_RESPONSE)
    }

    /// Moves the fetch onto a parallel queue of its own, with the body intent of a sync XHR.
    pub(crate) fn retarget_for_sync_xhr(&self) {
        // SAFETY: The fetch controller is live.
        unsafe { web_fetch_controller_retarget_for_sync_xhr(self.as_ptr()) };
    }
}

/// Aborts the fetch controller without an error, creating the fallback error in the realm of the settings object,
/// https://fetch.spec.whatwg.org/#fetch-controller-abort
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_fetch_controller_abort(
    controller: &LentCppCell<cpp_class::FetchController>,
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    CppFetchController::from_lent(controller).abort_with_error(vm, realm, None);
}
