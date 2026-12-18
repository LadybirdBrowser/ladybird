/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpScriptTransform, https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransform
//!
//! NB: C++ passes the frames to the worker and back, see WebRTC/RTCRtpScriptTransform.cpp.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, Ordering};

use libjs_rust::api::{MarkedVec, Trace, Value};

use super::rtcs_frame_receiver_transform::RTCSFrameReceiverTransform;
use super::rtcs_frame_sender_transform::RTCSFrameSenderTransform;
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::html::structured_serialize::structured_serialize_with_transfer;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::worker::Worker;

unsafe extern "C" {
    /// Creates the transformer of the transform in the worker that the WorkerAgentParent runs. Takes over the
    /// serialized options.
    fn web_rtc_rtp_script_transform_init(agent: *mut c_void, transform_id: u64, serialized_options: *mut c_void);
    /// Releases the transformer of the transform in the worker that the WorkerAgentParent runs.
    fn web_rtc_rtp_script_transform_teardown(agent: *mut c_void, transform_id: u64);
    fn web_rtc_rtp_script_transform_release_frame_written_callback(callback: NonNull<c_void>);
}

// https://w3c.github.io/webrtc-encoded-transform/#enumdef-rtcrtpscripttransformtype
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCRtpScriptTransformType {
    Sframe,
}

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-workerandparameters
pub(crate) struct WorkerAndParameters {
    pub(crate) worker: Ref<Worker>,
    pub(crate) r#type: Option<RTCRtpScriptTransformType>,
}

// https://w3c.github.io/webrtc-encoded-transform/#typedefdef-workerorworkerandparameters
pub(crate) enum WorkerOrWorkerAndParameters {
    Worker(Ref<Worker>),
    WorkerAndParameters(WorkerAndParameters),
}

// https://w3c.github.io/webrtc-encoded-transform/#typedefdef-rtcrtpsendertransform
#[derive(Clone, Copy, Trace)]
pub(crate) enum RTCRtpSenderTransform {
    RTCSFrameSenderTransform(Ref<RTCSFrameSenderTransform>),
    RTCRtpScriptTransform(Ref<RTCRtpScriptTransform>),
}

// https://w3c.github.io/webrtc-encoded-transform/#typedefdef-rtcrtpreceivertransform
#[derive(Clone, Copy, Trace)]
pub(crate) enum RTCRtpReceiverTransform {
    RTCSFrameReceiverTransform(Ref<RTCSFrameReceiverTransform>),
    RTCRtpScriptTransform(Ref<RTCRtpScriptTransform>),
}

/// A reference to a C++ callback that is given the frames that the worker writes, which this owns.
struct CppFrameWrittenCallback(NonNull<c_void>);

impl Drop for CppFrameWrittenCallback {
    fn drop(&mut self) {
        // SAFETY: This owns the reference.
        unsafe { web_rtc_rtp_script_transform_release_frame_written_callback(self.0) };
    }
}

// https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransform
#[derive(Trace)]
pub(crate) struct RTCRtpScriptTransform {
    // [[worker]]
    worker: Ref<Worker>,

    // [[useSFrame]]
    #[gc(untraced)]
    #[cfg_attr(
        web_idl_bindings,
        expect(dead_code, reason = "the transformer does not support SFrame yet")
    )]
    use_sframe: bool,

    /// The ID under which the worker knows the transformer of the transform.
    #[gc(untraced)]
    transform_id: u64,
    /// Whether the agent of the worker was told where the frames that the worker writes go.
    #[gc(untraced)]
    callback_registered: Cell<bool>,
    #[gc(untraced)]
    has_owner: Cell<bool>,
    #[gc(untraced)]
    detached: Cell<bool>,
    #[gc(untraced)]
    on_frame_written: RefCell<Option<CppFrameWrittenCallback>>,
}

impl Wrappable for RTCRtpScriptTransform {}

impl RTCRtpScriptTransform {
    /// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpscripttransform-rtcrtpscripttransform
    pub(crate) fn construct<'w>(
        cx: &mut BrandedCallContext<'w>,
        worker_or_worker_and_parameters: WorkerOrWorkerAndParameters,
        options: Option<world::Value<'w>>,
        transfer: Option<MarkedVec<'_, StoredValue>>,
    ) -> WebIdlResult<Ref<Self>> {
        static NEXT_TRANSFORM_ID: AtomicU64 = AtomicU64::new(1);

        // 1. Let worker be undefined.
        // 2. Let useSFrame be undefined.
        let (worker, use_sframe) = match worker_or_worker_and_parameters {
            // 3. If workerOrWorkerAndParameters is a Worker object, set worker to workerOrWorkerAndParameters and useSFrame
            //    to false.
            WorkerOrWorkerAndParameters::Worker(worker) => (worker, false),

            // 4. Otherwise, run the following substeps:
            //    4.1. Set worker to workerOrWorkerAndParameters["worker"].
            //    4.2. Set useSFrame to true if workerOrWorkerAndParameters["type"] is "sframe" and false otherwise.
            WorkerOrWorkerAndParameters::WorkerAndParameters(parameters) => (
                parameters.worker,
                parameters.r#type == Some(RTCRtpScriptTransformType::Sframe),
            ),
        };

        // NB: Steps 5 and 6 initialize the internal slots of the new object, which is created below.

        // 7. Let serializedOptions be the result of StructuredSerializeWithTransfer(options, transfer).
        let options = options.map_or(Value::UNDEFINED, world::Value::raw);
        let serialized_options = match transfer {
            Some(transfer) => structured_serialize_with_transfer(cx, options, &transfer.values())?,
            None => structured_serialize_with_transfer(cx, options, &[] as &[StoredValue])?,
        };
        let serialized_options = TransferRecord::into_cpp(serialized_options, cx.vm());

        let transform = allocate(cx.vm(), |_| Self {
            // 5. Initialize this's internal slot as follows: [[worker]] worker
            worker,

            // 6. Initialize this.[[useSFrame]] to useSFrame.
            use_sframe,

            transform_id: NEXT_TRANSFORM_ID.fetch_add(1, Ordering::Relaxed),
            callback_registered: Cell::new(false),
            has_owner: Cell::new(false),
            detached: Cell::new(false),
            on_frame_written: RefCell::new(None),
        });

        // 8. Queue a global task on the DOM manipulation task source with worker's WorkerGlobalScope to:
        //    8.1. Deserialize serializedOptions.
        //    8.2. Create an RTCRtpScriptTransformer with the deserialized options.
        //    8.3. Fire an event named rtctransform using RTCTransformEvent on the transformer's
        //         relevant global object.
        // NB: The worker's thread gets serializedOptions verbatim, and runs steps 8.1 to 8.3 in the worker's realm.
        if let Some(agent) = worker.agent() {
            // SAFETY: The agent is live, and C++ takes over the record.
            unsafe {
                web_rtc_rtp_script_transform_init(
                    agent.as_ptr(),
                    transform.transform_id,
                    serialized_options.into_raw(),
                );
            }
        }

        Ok(transform)
    }

    /// Takes the transform for the sender or receiver that it is being set on.
    pub(super) fn take_owner(&self) -> WebIdlResult<()> {
        // NB: A script transform belongs to the first sender or receiver it's set on, even once it's replaced there.
        if self.has_owner.replace(true) {
            return Err(dom_exception("InvalidStateError", "The transform is already in use"));
        }
        Ok(())
    }

    /// Releases the transformer in the worker once the transform is no longer attached to a sender or receiver.
    pub(super) fn detach(&self) {
        if self.detached.replace(true) {
            return;
        }
        self.on_frame_written.replace(None);
        if let Some(agent) = self.worker.agent() {
            // SAFETY: The agent is live.
            unsafe { web_rtc_rtp_script_transform_teardown(agent.as_ptr(), self.transform_id) };
        }
    }

    fn agent_unless_detached(&self) -> Option<CppCell> {
        self.worker.agent().filter(|_| !self.detached.get())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_script_transform_id(transform: &InterfaceCell) -> u64 {
    transform.implementation::<RTCRtpScriptTransform>().transform_id
}

/// The WorkerAgentParent that frames go to, or null if the worker was terminated or the transform was detached.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_script_transform_agent(transform: &InterfaceCell) -> *mut c_void {
    let agent = transform
        .implementation::<RTCRtpScriptTransform>()
        .agent_unless_detached();
    agent.map_or(core::ptr::null_mut(), |agent| agent.as_ptr())
}

/// Notes that the agent was told where the frames that the worker writes go, and returns whether it had been before.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_script_transform_note_callback_registered(transform: &InterfaceCell) -> bool {
    transform
        .implementation::<RTCRtpScriptTransform>()
        .callback_registered
        .replace(true)
}

/// The C++ callback that is given the frames that the worker writes, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_script_transform_on_frame_written(transform: &InterfaceCell) -> *mut c_void {
    transform
        .implementation::<RTCRtpScriptTransform>()
        .on_frame_written
        .borrow()
        .as_ref()
        .map_or(core::ptr::null_mut(), |callback| callback.0.as_ptr())
}

/// # Safety
///
/// `callback` must be a reference to a C++ callback for written frames that the caller hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_rtp_script_transform_set_on_frame_written(
    transform: &InterfaceCell,
    callback: NonNull<c_void>,
) {
    transform
        .implementation::<RTCRtpScriptTransform>()
        .on_frame_written
        .replace(Some(CppFrameWrittenCallback(callback)));
}
