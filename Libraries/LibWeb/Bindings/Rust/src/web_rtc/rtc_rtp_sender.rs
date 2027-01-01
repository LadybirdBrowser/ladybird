/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpSender, https://w3c.github.io/webrtc-pc/#rtcrtpsender-interface
//!
//! NB: C++ encodes the media of a sender and hands it to the WebRTC process, see WebRTC/PeerConnectionMedia.cpp.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{RecordedCell, Trace, Vm};
use libwebrtcclient_rust::webrtc_client_server::messages;

use super::agent;
use super::encoded_streams::EncodedStreamsSlot;
use super::rtc_peer_connection::RTCPeerConnection;
use super::rtc_rtp_capabilities::capabilities_for_sending;
use super::rtc_rtp_script_transform::{RTCRtpScriptTransform, RTCRtpSenderTransform};
use crate::bindings::interface::{
    InterfaceCell, Ref, Wrappable, allocate, cell_into_abi, with_temporary_execution_context,
};
use crate::bindings::promise::{TaskSource, queue_a_task};
use crate::bindings::world::{BrandedCallContext, StoredPromise, Value};
use crate::bindings::{Exception, WebIdlResult};
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::AnyMediaStreamTrack;
use crate::streams::readable_stream::ReadableStream;
use crate::streams::writable_stream::WritableStream;

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpparameters
#[derive(Clone, Default)]
pub(crate) struct RTCRtpParameters {
    pub(crate) codecs: Vec<RTCRtpCodecParameters>,
    pub(crate) header_extensions: Vec<RTCRtpHeaderExtensionParameters>,
    pub(crate) rtcp: RTCRtcpParameters,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsendparameters
#[derive(Clone, Default)]
pub(crate) struct RTCRtpSendParameters {
    pub(crate) parent: RTCRtpParameters,
    pub(crate) encodings: Vec<RTCRtpEncodingParameters>,
    pub(crate) transaction_id: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpcodingparameters
#[derive(Clone, Default)]
pub(crate) struct RTCRtpCodingParameters {
    pub(crate) rid: Option<Utf16String>,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpencodingparameters
#[derive(Clone)]
pub(crate) struct RTCRtpEncodingParameters {
    pub(crate) parent: RTCRtpCodingParameters,
    pub(crate) active: bool,
    pub(crate) codec: Option<RTCRtpCodec>,
    pub(crate) max_bitrate: Option<u32>,
    pub(crate) max_framerate: Option<f64>,
    pub(crate) scale_resolution_down_by: Option<f64>,
    pub(crate) ssrc: Option<u32>,
}

impl Default for RTCRtpEncodingParameters {
    fn default() -> Self {
        Self {
            parent: RTCRtpCodingParameters::default(),
            active: true,
            codec: None,
            max_bitrate: None,
            max_framerate: None,
            scale_resolution_down_by: None,
            ssrc: None,
        }
    }
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtcpparameters
#[derive(Clone, Default)]
pub(crate) struct RTCRtcpParameters {
    pub(crate) cname: Option<Utf16String>,
    pub(crate) reduced_size: Option<bool>,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpheaderextensionparameters
#[derive(Clone)]
pub(crate) struct RTCRtpHeaderExtensionParameters {
    pub(crate) encrypted: bool,
    pub(crate) id: u16,
    pub(crate) uri: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpcodec
#[derive(Clone)]
pub(crate) struct RTCRtpCodec {
    pub(crate) channels: Option<u16>,
    pub(crate) clock_rate: u32,
    pub(crate) mime_type: Utf16String,
    pub(crate) sdp_fmtp_line: Option<Utf16String>,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpcodecparameters
#[derive(Clone)]
pub(crate) struct RTCRtpCodecParameters {
    pub(crate) parent: RTCRtpCodec,
    pub(crate) payload_type: u8,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpcapabilities
pub(crate) struct RTCRtpCapabilities {
    pub(crate) codecs: Vec<RTCRtpCodec>,
    pub(crate) header_extensions: Vec<RTCRtpHeaderExtensionCapability>,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpheaderextensioncapability
pub(crate) struct RTCRtpHeaderExtensionCapability {
    pub(crate) uri: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcsetparameteroptions
pub(crate) struct RTCSetParameterOptions {}

/// See the RTCInsertableStreams dictionary in WebRTC/RTCRtpSender.idl.
pub(crate) struct RTCInsertableStreams {
    pub(crate) readable: Option<Ref<ReadableStream>>,
    pub(crate) writable: Option<Ref<WritableStream>>,
}

// https://w3c.github.io/webrtc-pc/#rtcrtpsender-interface
#[derive(Trace)]
pub(crate) struct RTCRtpSender {
    connection: Ref<RTCPeerConnection>,
    /// The ID under which the WebRTC process knows the sender.
    #[gc(untraced)]
    sender_id: u64,
    #[gc(untraced)]
    ssrc: Cell<u32>,
    /// Whether the WebRTC process has said that it sends under the SSRC.
    #[gc(untraced)]
    ssrc_confirmed: Cell<bool>,

    // [[SenderTrack]]
    track: RecordedCell<Option<AnyMediaStreamTrack>>,

    // [[AssociatedMediaStreamIds]]
    #[gc(untraced)]
    associated_media_stream_ids: RefCell<Vec<Utf16String>>,

    // [[SendEncodings]]
    #[gc(untraced)]
    send_encodings: RefCell<Vec<RTCRtpEncodingParameters>>,

    // [[LastReturnedParameters]]
    #[gc(untraced)]
    last_returned_parameters: RefCell<Option<RTCRtpSendParameters>>,

    transform: RecordedCell<Option<RTCRtpSenderTransform>>,

    /// An RTCRtpScriptTransform takes precedence over these streams.
    encoded_streams: EncodedStreamsSlot,
}

impl Wrappable for RTCRtpSender {}

/// What the steps that setParameters() takes in parallel capture.
#[derive(Clone, Trace)]
struct SetParametersSteps {
    sender: Ref<RTCRtpSender>,
    promise: StoredPromise,
    #[gc(untraced)]
    encodings: Vec<RTCRtpEncodingParameters>,
}

impl RTCRtpSender {
    pub(super) fn create(vm: &Vm, connection: Ref<RTCPeerConnection>, sender_id: u64, ssrc: u32) -> Ref<Self> {
        // Seed [[SendEncodings]] with a single encoding mirroring the wire-side SSRC. This is what consumers like
        // Discord's EncryptionWorker read out of `getParameters().encodings[0].ssrc` to register their userId mapping.
        let encoding = RTCRtpEncodingParameters {
            ssrc: Some(ssrc),
            ..Default::default()
        };
        allocate(vm, |_| Self {
            connection,
            sender_id,
            ssrc: Cell::new(ssrc),
            ssrc_confirmed: Cell::new(false),
            track: RecordedCell::new(None),
            associated_media_stream_ids: RefCell::default(),
            send_encodings: RefCell::new(vec![encoding]),
            last_returned_parameters: RefCell::new(None),
            transform: RecordedCell::new(None),
            encoded_streams: EncodedStreamsSlot::default(),
        })
    }

    pub(super) fn connection(&self) -> Ref<RTCPeerConnection> {
        self.connection
    }

    pub(super) fn track_value(&self) -> Option<AnyMediaStreamTrack> {
        self.track.get()
    }

    /// Associates the sender with the streams, https://w3c.github.io/webrtc-pc/#dfn-create-an-rtcrtpsender
    pub(super) fn set_associated_media_streams(&self, streams: &[Ref<MediaStream>]) {
        // Set sender.[[AssociatedMediaStreamIds]] to an empty set.
        let mut ids: Vec<Utf16String> = Vec::new();
        // For each stream in streams, add stream.id to [[AssociatedMediaStreamIds]] if it's not already there.
        for stream in streams {
            if !ids.contains(stream.id_value()) {
                ids.push(stream.id_value().clone());
            }
        }
        self.associated_media_stream_ids.replace(ids);
    }

    pub(super) fn sender_id(&self) -> u64 {
        self.sender_id
    }

    fn set_ssrc(&self, ssrc: u32) {
        self.ssrc.set(ssrc);
        self.ssrc_confirmed.set(true);
        let mut send_encodings = self.send_encodings.borrow_mut();
        if send_encodings.is_empty() {
            send_encodings.push(RTCRtpEncodingParameters::default());
        }
        send_encodings[0].ssrc = Some(ssrc);

        // Rebuild getParameters() with the updated SSRC.
        self.last_returned_parameters.replace(None);
    }

    pub(super) fn set_track(this: &Ref<Self>, track: Option<AnyMediaStreamTrack>) {
        this.track.set(track);
        this.connection.media().on_sender_track_changed(*this);
    }

    fn script_transform(&self) -> Option<Ref<RTCRtpScriptTransform>> {
        match self.transform.get() {
            Some(RTCRtpSenderTransform::RTCRtpScriptTransform(transform)) => Some(transform),
            Some(RTCRtpSenderTransform::RTCSFrameSenderTransform(_)) | None => None,
        }
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
    pub(crate) fn track(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<AnyMediaStreamTrack>> {
        Ok(self.track.get())
    }

    /// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpsender-transform
    pub(crate) fn transform(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<RTCRtpSenderTransform>> {
        Ok(self.transform.get())
    }

    /// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpsender-transform
    pub(crate) fn set_transform(
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        value: Option<RTCRtpSenderTransform>,
    ) -> WebIdlResult<()> {
        if let Some(RTCRtpSenderTransform::RTCRtpScriptTransform(new_script_transform)) = value {
            new_script_transform.take_owner()?;
        }
        if let Some(old_script_transform) = this.script_transform() {
            old_script_transform.detach();
        }
        this.transform.set(value);
        this.connection.media().on_sender_transform_changed(*this);
        Ok(())
    }

    /// Chromium's createEncodedStreams(), see encoded_streams.rs.
    pub(crate) fn create_encoded_streams(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<RTCInsertableStreams> {
        let streams = this.encoded_streams.create(cx)?;
        this.connection.media().on_sender_transform_changed(*this);
        Ok(streams)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-getcapabilities
    pub(crate) fn get_capabilities(
        _: &BrandedCallContext<'_>,
        kind: Utf16String,
    ) -> WebIdlResult<Option<RTCRtpCapabilities>> {
        Ok(capabilities_for_sending(&kind))
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-setparameters
    pub(crate) fn set_parameters(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        parameters: RTCRtpSendParameters,
        _: RTCSetParameterOptions,
    ) -> WebIdlResult<()> {
        // 1. Let parameters be the method's first argument.
        // 2. Let sender be the RTCRtpSender object on which setParameters is invoked.

        // FIXME: 3. Let transceiver be the RTCRtpTransceiver object associated with sender (i.e. sender is transceiver.[[Sender]]).
        // FIXME: 4. If transceiver.[[Stopping]] is true, return a promise rejected with a newly created InvalidStateError.

        // FIXME: 5. If sender.[[LastReturnedParameters]] is null, return a promise rejected with a newly created InvalidStateError.
        //        Real browsers strictly require a getParameters() round-trip before each setParameters(); we don't
        //        enforce that yet because some apps (e.g. Discord's setTransceiverEncodingParameters) call
        //        setParameters early in setup before any getParameters.

        // FIXME: 6. Validate parameters by running the setParameters validation steps.

        // 7. Let p be a new promise.
        // NB: The bindings create p.

        // 8. In parallel, configure the media stack to use parameters to transmit sender.[[SenderTrack]].
        //    FIXME: actually wire `parameters` into the media stack (bitrate caps, encoding rid, etc).
        let steps = SetParametersSteps {
            sender: *this,
            promise,
            encodings: parameters.encodings,
        };
        queue_a_task(cx.vm(), TaskSource::Networking, steps, |vm, steps| {
            let sender = steps.sender;
            // NB: Resolving the promise needs a running execution context, which tasks do not come with.
            with_temporary_execution_context(sender.connection.realm(), || {
                // 8.1. If the media stack is successfully configured with parameters, queue a task to run the following steps:
                //   8.1.1. Set sender.[[LastReturnedParameters]] to null.
                sender.last_returned_parameters.replace(None);

                //   8.1.2. Set sender.[[SendEncodings]] to parameters.encodings.
                sender.send_encodings.replace(steps.encodings);

                //   8.1.3. Resolve p with undefined.
                steps.promise.resolve(vm, Value::UNDEFINED);

                // 8.2. If any error occurred while configuring the media stack, queue a task to run the following steps:
                //   8.2.1. If an error occurred due to hardware resources not being available, reject p with a newly
                //          created RTCError whose errorDetail is set to "hardware-encoder-not-available" and abort
                //          these steps.
                //   8.2.2. If an error occurred due to a hardware encoder not supporting parameters, reject p with a
                //          newly created RTCError whose errorDetail is set to "hardware-encoder-error" and abort these
                //          steps.
                //   8.2.3. For all other errors, reject p with a newly created OperationError.
            });
        });

        // 9. Return p.
        Ok(())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-getparameters
    pub(crate) fn get_parameters(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<RTCRtpSendParameters> {
        // Applications can read encodings immediately after addTrack, before the asynchronous acknowledgement. DAVE
        // must register the actual wire SSRC.
        if !this.ssrc_confirmed.get() && !this.connection.is_closed() {
            let request = messages::GetSenderSsrc {
                sender_id: this.sender_id,
            };
            // NB: The WebRTC process answers with 0 if it does not know one.
            let ssrc = agent::existing_helper()
                .and_then(|helper| helper.request(request))
                .map_or(0, |response| response.ssrc);
            if ssrc != 0 {
                this.set_ssrc(ssrc);
            }
        }

        // 1. Let sender be the RTCRtpSender object on which the getter was invoked.

        // 2. If sender.[[LastReturnedParameters]] is not null, return sender.[[LastReturnedParameters]], and abort these steps.
        if let Some(last_returned_parameters) = &*this.last_returned_parameters.borrow() {
            return Ok(last_returned_parameters.clone());
        }

        // 3. Let result be a new RTCRtpSendParameters dictionary constructed as follows:
        let result = RTCRtpSendParameters {
            //    transactionId is set to a new unique identifier.
            // FIXME: assign a fresh transaction id.
            //    encodings is set to the value of the [[SendEncodings]] internal slot.
            encodings: this.send_encodings.borrow().clone(),
            //    The headerExtensions sequence is populated based on the header extensions that have been negotiated for sending.
            // FIXME: populate from negotiated header extensions.
            //    codecs is set to the value of the [[SendCodecs]] internal slot.
            // FIXME: populate from [[SendCodecs]].
            //    rtcp.cname is set to the CNAME of the associated RTCPeerConnection. rtcp.reducedSize is set to true if
            //        reduced-size RTCP has been negotiated for sending, and false otherwise.
            // FIXME: populate rtcp.cname and rtcp.reducedSize from the connection.
            ..Default::default()
        };

        // 4. Set sender.[[LastReturnedParameters]] to result.
        this.last_returned_parameters.replace(Some(result.clone()));

        // 5. Queue a task that sets sender.[[LastReturnedParameters]] to null.
        queue_a_task(cx.vm(), TaskSource::Networking, *this, |_, sender| {
            sender.last_returned_parameters.replace(None);
        });

        // 6. Return result.
        Ok(result)
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-replacetrack
    pub(crate) fn replace_track(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        with_track: Option<AnyMediaStreamTrack>,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let reject = |exception: Exception| {
            promise.reject_with_exception(vm, exception);
            Ok(())
        };

        if this.connection.is_closed() {
            return reject(Exception::dom("InvalidStateError", "RTCPeerConnection is closed"));
        }
        if let Some(transceiver) = this.connection.transceiver_of_sender(*this) {
            if transceiver.is_stopping() || transceiver.is_stopped() {
                return reject(Exception::dom("InvalidStateError", "Transceiver is stopped"));
            }
            let kind = transceiver.receiver_value().track_value().kind_value();
            if with_track.is_some_and(|track| track.kind_value() != kind) {
                return reject(Exception::type_error("Replacement track has a different kind"));
            }
        }
        Self::set_track(this, with_track);
        promise.resolve(vm, Value::UNDEFINED);
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_sender_id(sender: &InterfaceCell) -> u64 {
    sender.implementation::<RTCRtpSender>().sender_id
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_sender_ssrc(sender: &InterfaceCell) -> u32 {
    sender.implementation::<RTCRtpSender>().ssrc.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_sender_set_ssrc(sender: &InterfaceCell, ssrc: u32) {
    sender.implementation::<RTCRtpSender>().set_ssrc(ssrc);
}

/// The track of the sender, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_sender_track(sender: &InterfaceCell) -> *mut c_void {
    let track = sender.implementation::<RTCRtpSender>().track.get();
    track.map_or(core::ptr::null_mut(), AnyMediaStreamTrack::as_abi)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_sender_has_transform(sender: &InterfaceCell) -> bool {
    let sender = sender.implementation::<RTCRtpSender>();
    sender.transform.get().is_some() || sender.encoded_streams.exists()
}

/// The transform of the sender if it is an RTCRtpScriptTransform, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_sender_script_transform(sender: &InterfaceCell) -> *mut c_void {
    let script_transform = sender.implementation::<RTCRtpSender>().script_transform();
    script_transform.map_or(core::ptr::null_mut(), cell_into_abi)
}

/// Returns null until the sender creates its streams.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_sender_encoded_streams(sender: &InterfaceCell) -> *mut c_void {
    sender.implementation::<RTCRtpSender>().encoded_streams.as_ptr()
}
