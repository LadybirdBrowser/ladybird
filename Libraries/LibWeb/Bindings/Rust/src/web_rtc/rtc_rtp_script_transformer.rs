/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpScriptTransformer, https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransformer

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderClass, EmbedderValue, Gc, GcRefCell, Realm, Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{
    Interface, InterfaceCell, Ref, Wrappable, allocate, cell_into_abi, implementation_if_wrapper, wrap,
};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue};
use crate::html::structured_serialize::cpp::SerializedTransferRecord;
use crate::html::structured_serialize::structured_deserialize_with_transfer;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::streams::algorithms::{AbortAlgorithm, CloseAlgorithm, WriteAlgorithm};
use crate::streams::generic_transform_stream::{TransformSteps, create_and_set_up};
use crate::streams::readable_stream::ReadableStream;
use crate::streams::readable_stream_default_controller::readable_stream_default_controller_get_desired_size;
use crate::streams::transform_stream::TransformStream;
use crate::streams::underlying_source::ReadableStreamController;
use crate::streams::writable_stream::WritableStream;
use crate::web_rtc::rtc_encoded_audio_frame::RTCEncodedAudioFrame;
use crate::web_rtc::rtc_encoded_video_frame::RTCEncodedVideoFrame;

unsafe extern "C" {
    /// Hands the frame that was written to [[writable]], an RTCEncodedAudioFrame or an RTCEncodedVideoFrame as the kind
    /// of frame says, or what else was written if the kind is none, to the WriteEncodedDataAlgorithm.
    fn web_rtc_rtp_script_transformer_write_encoded_data(
        algorithm: *mut c_void,
        kind: WrittenFrameKind,
        frame: *mut c_void,
    );
}

/// The kinds of what script writes to [[writable]], as RTCRtpScriptTransformer.cpp has them.
#[repr(u8)]
#[derive(Clone, Copy)]
enum WrittenFrameKind {
    None = 0,
    Audio = 1,
    Video = 2,
}

/// The steps of the TransformStream whose readable side is [[readable]], which nothing writes to.
#[derive(Trace)]
struct ReadableSourceSteps;

static READABLE_SOURCE_STEPS_CLASS: EmbedderClass<ReadableSourceSteps> =
    EmbedderClass::new("RTCRtpScriptTransformerReadableSourceSteps");

impl EmbedderValue for ReadableSourceSteps {
    const CLASS: &'static EmbedderClass<Self> = &READABLE_SOURCE_STEPS_CLASS;
}

impl TransformSteps for ReadableSourceSteps {
    fn transform(&self, _: &BrandedCallContext<'_>, _: Ref<TransformStream>, _: Value) -> WebIdlResult<()> {
        Ok(())
    }

    fn flush(&self, _: &BrandedCallContext<'_>, _: Ref<TransformStream>) -> WebIdlResult<()> {
        Ok(())
    }
}

// https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransformer
#[derive(Trace)]
pub(crate) struct RTCRtpScriptTransformer {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    /// [[frameSource]], modeled as the algorithm that hands a frame that was written to [[writable]] to the next
    /// stage of the pipeline. The host sets it right after creating the transformer.
    write_encoded_data: GcRefCell<Option<CppCell>>,
    // [[options]]
    options: StoredValue,
    /// The TransformStream whose readable side is [[readable]].
    readable_source: Ref<TransformStream>,
    // [[readable]]
    readable: Ref<ReadableStream>,
    // [[writable]]
    writable: Ref<WritableStream>,
    // [[lastReceivedFrameCounter]]
    #[gc(untraced)]
    last_received_frame_counter: Cell<u64>,
    // [[lastEnqueuedFrameCounter]]
    #[gc(untraced)]
    last_enqueued_frame_counter: Cell<u64>,
}

impl Wrappable for RTCRtpScriptTransformer {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for RTCRtpScriptTransformer {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl RTCRtpScriptTransformer {
    // https://w3c.github.io/webrtc-encoded-transform/#create-an-rtcrtpscripttransformer
    fn create(cx: &BrandedCallContext<'_>, options: Value) -> Ref<RTCRtpScriptTransformer> {
        // 1. Let transformer be a new RTCRtpScriptTransformer with:
        //    [[frameSource]] = undefined (set later via set_write_encoded_data_algorithm)
        //    [[options]] = options
        //    [[readable]] = a new ReadableStream
        //    [[writable]] = a new WritableStream
        //    [[lastReceivedFrameCounter]] = 0
        //    [[lastEnqueuedFrameCounter]] = 0

        // 2. Set up transformer.[[readable]]. The readEncodedData algorithm provides
        //    encoded frames to it. In our model, frames are pushed in via
        //    enqueue_encoded_frame from the upstream [[frameSource]] (the depacketizer
        //    on the parent side), so the pull is a no-op.
        // NB: Frames are enqueued into the readable side of a TransformStream whose writable side nothing writes to.
        let readable_source = create_and_set_up(cx, ReadableSourceSteps);
        let writable = allocate(cx.vm(), |defer_gc| WritableStream::new(defer_gc, cx.realm()));
        let transformer = allocate(cx.vm(), |_| RTCRtpScriptTransformer {
            event_target: CppEventTarget::new(),
            realm: cx.realm(),
            write_encoded_data: GcRefCell::new(None),
            options: options.into(),
            readable_source,
            readable: readable_source.readable_stream(),
            writable,
            last_received_frame_counter: Cell::new(0),
            last_enqueued_frame_counter: Cell::new(0),
        });
        transformer.event_target.set_owner(transformer);

        // 3. Let writeAlgorithm be an action that runs writeEncodedData with this as
        //    parameter and frame as input, given frame.
        // 4. Set up transformer.[[writable]] with its writeAlgorithm set to writeAlgorithm
        //    and its highWaterMark set to Infinity.
        WritableStream::set_up(
            writable,
            cx,
            WriteAlgorithm::RTCRtpScriptTransformer(transformer),
            CloseAlgorithm::ReturnsResolvedUndefined,
            AbortAlgorithm::ReturnsResolvedUndefined,
            f64::INFINITY,
        );

        // 5. Return transformer.
        transformer
    }

    /// The writeAlgorithm of [[writable]], which runs writeEncodedData given the frame.
    pub(crate) fn write_algorithm(&self, cx: &BrandedCallContext<'_>, frame: Value) -> StoredPromise {
        // writeEncodedData step: hand the transformed frame to [[frameSource]] for
        // continued pipeline processing (decode, playback, or send-out for senders).
        let write_encoded_data = self.write_encoded_data.borrow().clone();
        if let Some(write_encoded_data) = write_encoded_data {
            let (kind, cell) = if !frame.is_object() {
                (WrittenFrameKind::None, core::ptr::null_mut())
            } else if let Some(audio) = implementation_if_wrapper::<RTCEncodedAudioFrame>(frame.as_object()) {
                (WrittenFrameKind::Audio, cell_into_abi(audio))
            } else if let Some(video) = implementation_if_wrapper::<RTCEncodedVideoFrame>(frame.as_object()) {
                (WrittenFrameKind::Video, cell_into_abi(video))
            } else {
                (WrittenFrameKind::None, core::ptr::null_mut())
            };
            // SAFETY: The algorithm is a live WriteEncodedDataAlgorithm, and the frame is null or live.
            unsafe { web_rtc_rtp_script_transformer_write_encoded_data(write_encoded_data.as_ptr(), kind, cell) };
        }
        StoredPromise::create_resolved(cx.vm(), self.realm, world::Value::UNDEFINED)
    }

    /// The realm of the transformer, in which the frames that enter its script transform are created.
    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    /// Enqueues a frame from [[frameSource]], whose wrapper is created in the realm of the transformer, into
    /// [[readable]], returning whether that did not throw.
    pub(crate) fn enqueue_encoded_frame<T: Interface>(&self, vm: &Vm, frame: Ref<T>) -> bool {
        let wrapper = with_call_context(vm, self.realm, |cx| wrap(cx, frame));
        self.enqueue_frame(vm, Value::from_object(wrapper)).is_ok()
    }

    /// Enqueues a frame from [[frameSource]] into [[readable]].
    fn enqueue_frame(&self, vm: &Vm, frame: Value) -> WebIdlResult<()> {
        if !self.readable.is_readable() {
            return Ok(());
        }
        // Bound unread frames to ten (200 ms of audio at 20 ms per packet) to avoid a backlog.
        // Consumers already handle missing frames because the transform script may drop them.
        // NB: The readable side of a TransformStream has a highWaterMark of 0, so its desired size is minus its queue size.
        if let Some(ReadableStreamController::ReadableStreamDefaultController(controller)) = self.readable.controller()
            && readable_stream_default_controller_get_desired_size(controller).is_some_and(|size| size <= -10.0)
        {
            return Ok(());
        }
        self.last_received_frame_counter
            .set(self.last_received_frame_counter.get() + 1);
        TransformStream::enqueue(self.readable_source, vm, frame)?;
        self.last_enqueued_frame_counter
            .set(self.last_enqueued_frame_counter.get() + 1);
        Ok(())
    }

    pub(crate) fn readable(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ReadableStream>> {
        Ok(self.readable)
    }

    pub(crate) fn writable(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<WritableStream>> {
        Ok(self.writable)
    }

    pub(crate) fn options<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.options.load(cx))
    }
}

/// A new RTCRtpScriptTransformer in the realm of the settings object, whose options are the result of deserializing
/// the serialized options, which C++ lends, in that realm, or null if that throws.
///
/// # Safety
///
/// `serialized_options` must be a record that C++ lends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_rtp_script_transformer_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    serialized_options: *mut c_void,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    with_call_context(vm, realm, |cx| {
        // SAFETY: The caller lends the record.
        let record = TransferRecord::from_cpp(vm, unsafe { SerializedTransferRecord::from_raw(serialized_options) });
        let deserialized = structured_deserialize_with_transfer(cx, record).map(|record| record.deserialized);
        TransferRecord::discard(record);
        match deserialized {
            Ok(options) => cell_into_abi(RTCRtpScriptTransformer::create(cx, options)),
            Err(_) => core::ptr::null_mut(),
        }
    })
}

/// Sets [[frameSource]] to the WriteEncodedDataAlgorithm, or to nothing if it is null.
///
/// # Safety
///
/// `algorithm` must be null or a live WriteEncodedDataAlgorithm.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_rtp_script_transformer_set_write_encoded_data_algorithm(
    transformer: &InterfaceCell,
    algorithm: *mut c_void,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes null or a live cell.
    let algorithm = (!algorithm.is_null()).then(|| unsafe { CppCell::from_raw(algorithm) });
    *transformer
        .implementation::<RTCRtpScriptTransformer>()
        .write_encoded_data
        .borrow_mut(vm) = algorithm;
}
