/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The definitions of WebRTC/RTCRtpScriptTransform.idl that the interfaces implemented in Rust use, and the
//! constructor of RTCRtpScriptTransform, https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransform

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{MarkedVec, Value};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{ConstructedCppCell, Ref, cell_into_abi};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::html::structured_serialize::structured_serialize_with_transfer;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::worker::Worker;

unsafe extern "C" {
    /// Steps 5, 6 and 8 of the constructor, which take over the serialized options.
    fn web_rtc_rtp_script_transform_create_for_constructor(
        worker: *mut c_void,
        use_sframe: bool,
        serialized_options: *mut c_void,
    ) -> *mut c_void;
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

// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpscripttransform-rtcrtpscripttransform
pub(crate) fn construct<'w>(
    cx: &mut BrandedCallContext<'w>,
    worker_or_worker_and_parameters: WorkerOrWorkerAndParameters,
    options: Option<world::Value<'w>>,
    transfer: Option<MarkedVec<'_, StoredValue>>,
) -> WebIdlResult<ConstructedCppCell> {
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

    // NB: Steps 5 and 6 initialize the internal slots of the new object, which C++ creates below.

    // 7. Let serializedOptions be the result of StructuredSerializeWithTransfer(options, transfer).
    let options = options.map_or(Value::UNDEFINED, world::Value::raw);
    let serialized_options = match transfer {
        Some(transfer) => structured_serialize_with_transfer(cx, options, &transfer.values())?,
        None => structured_serialize_with_transfer(cx, options, &[] as &[StoredValue])?,
    };
    let serialized_options = TransferRecord::into_cpp(serialized_options, cx.vm(), cx.realm());

    // SAFETY: The worker is live, and C++ takes over the record.
    let transform = unsafe {
        web_rtc_rtp_script_transform_create_for_constructor(
            cell_into_abi(worker),
            use_sframe,
            serialized_options.into_raw(),
        )
    };
    Ok(ConstructedCppCell(
        NonNull::new(transform).expect("LibWeb creates the transform"),
    ))
}
