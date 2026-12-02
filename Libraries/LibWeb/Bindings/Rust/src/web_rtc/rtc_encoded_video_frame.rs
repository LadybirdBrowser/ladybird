/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCEncodedVideoFrame, https://w3c.github.io/webrtc-encoded-transform/#rtcencodedvideoframe

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{ArrayBuffer, Gc, Object, Trace, clone_array_buffer};

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, realm_arguments, wrap};
use crate::bindings::{CallContext, Exception, WebIdlResult};

// https://w3c.github.io/webcodecs/#enumdef-encodedvideochunktype
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodedVideoChunkType {
    Key,
    Delta,
}

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-rtcencodedframemetadata
#[derive(Clone, Default)]
pub(crate) struct RTCEncodedFrameMetadata {
    pub(crate) capture_time: Option<f64>,
    pub(crate) contributing_sources: Option<Vec<u32>>,
    pub(crate) mime_type: Option<Utf16String>,
    pub(crate) payload_type: Option<u8>,
    pub(crate) receive_time: Option<f64>,
    pub(crate) rtp_timestamp: Option<u32>,
    pub(crate) sender_capture_time_offset: Option<f64>,
    pub(crate) synchronization_source: Option<u32>,
}

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-rtcencodedvideoframemetadata
#[derive(Clone, Default)]
pub(crate) struct RTCEncodedVideoFrameMetadata {
    pub(crate) parent: RTCEncodedFrameMetadata,
    pub(crate) dependencies: Option<Vec<u64>>,
    pub(crate) frame_id: Option<u64>,
    pub(crate) height: Option<u16>,
    pub(crate) spatial_index: Option<u32>,
    pub(crate) temporal_index: Option<u32>,
    pub(crate) timestamp: Option<i64>,
    pub(crate) width: Option<u16>,
}

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-rtcencodedvideoframeoptions
pub(crate) struct RTCEncodedVideoFrameOptions {
    pub(crate) metadata: Option<RTCEncodedVideoFrameMetadata>,
}

/// Overrides the field of the metadata with the source's, if the source has it.
pub(crate) fn override_present_field<T: Clone>(field: &mut Option<T>, source: Option<&T>) {
    if let Some(source) = source {
        *field = Some(source.clone());
    }
}

impl RTCEncodedFrameMetadata {
    /// Overrides each field of the metadata that the source has.
    pub(crate) fn override_present_fields(&mut self, source: &Self) {
        override_present_field(&mut self.synchronization_source, source.synchronization_source.as_ref());
        override_present_field(&mut self.payload_type, source.payload_type.as_ref());
        override_present_field(&mut self.contributing_sources, source.contributing_sources.as_ref());
        override_present_field(&mut self.rtp_timestamp, source.rtp_timestamp.as_ref());
        override_present_field(&mut self.receive_time, source.receive_time.as_ref());
        override_present_field(&mut self.capture_time, source.capture_time.as_ref());
        override_present_field(
            &mut self.sender_capture_time_offset,
            source.sender_capture_time_offset.as_ref(),
        );
        override_present_field(&mut self.mime_type, source.mime_type.as_ref());
    }
}

/// The result of CloneArrayBuffer(data, 0, data.[[ArrayBufferByteLength]]), the data of a frame that is constructed
/// from one with the data.
pub(crate) fn clone_frame_data(cx: &CallContext, data: Gc<ArrayBuffer>) -> WebIdlResult<Gc<ArrayBuffer>> {
    // AD-HOC: CloneArrayBuffer is given a buffer that isn't detached, which script can do to a frame's data.
    if data.is_detached() {
        return Err(Exception::TypeError(Utf16String::from_ascii(
            b"The frame's data is detached",
        )));
    }
    Ok(clone_array_buffer(cx.vm(), data, 0, data.byte_length())?)
}

/// What a transform can't change about a frame, which WebRTC/RTCEncodedVideoFrame.cpp keeps as an
/// EncodedFrame::Video.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RTCEncodedVideoFrameVideo {
    codec: u8,
    is_key_frame: bool,
    frame_id: u64,
    sender_pipeline: u64,
    receiver_id: u64,
}

/// What a frame on its way through a script transform carries besides its data, as WebRTC/RTCEncodedVideoFrame.cpp
/// has it.
#[repr(C)]
pub struct RTCEncodedVideoFramePacket {
    ssrc: u32,
    payload_type: u8,
    rtp_timestamp: u32,
    video: RTCEncodedVideoFrameVideo,
}

// https://w3c.github.io/webrtc-encoded-transform/#rtcencodedvideoframe
#[derive(Trace)]
pub(crate) struct RTCEncodedVideoFrame {
    // [[data]]
    data: Cell<Gc<ArrayBuffer>>,
    // [[metadata]]
    #[gc(untraced)]
    metadata: RTCEncodedVideoFrameMetadata,
    // What a transform can't change about the frame.
    #[gc(untraced)]
    video: RTCEncodedVideoFrameVideo,
}

impl Wrappable for RTCEncodedVideoFrame {}

impl RTCEncodedVideoFrame {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtcencodedvideoframe-constructor
    pub(crate) fn construct(
        cx: &mut CallContext,
        original_frame: Ref<RTCEncodedVideoFrame>,
        options: RTCEncodedVideoFrameOptions,
    ) -> WebIdlResult<Self> {
        // 1. Set this.[[data]] to the result of CloneArrayBuffer(originalFrame.[[data]], 0,
        //    originalFrame.[[data]].[[ArrayBufferByteLength]]).
        let data = clone_frame_data(cx, original_frame.data.get())?;

        // 2. Let [[metadata]] represent the metadata associated with this newly constructed frame.
        //    1. For each {[[key]],[[value]]} pair of originalFrame.[[metadata]], set this.[[metadata]].[[key]] to a
        //       deep copy of [[value]].
        let mut metadata = original_frame.metadata.clone();

        //    2. If options.metadata is present, for each {[[key]],[[value]]} pair in options.metadata, set
        //       this.[[metadata]].[[key]] to a deep copy of [[value]].
        if let Some(source) = &options.metadata {
            metadata.parent.override_present_fields(&source.parent);
            override_present_field(&mut metadata.frame_id, source.frame_id.as_ref());
            override_present_field(&mut metadata.dependencies, source.dependencies.as_ref());
            override_present_field(&mut metadata.width, source.width.as_ref());
            override_present_field(&mut metadata.height, source.height.as_ref());
            override_present_field(&mut metadata.spatial_index, source.spatial_index.as_ref());
            override_present_field(&mut metadata.temporal_index, source.temporal_index.as_ref());
            override_present_field(&mut metadata.timestamp, source.timestamp.as_ref());
        }

        Ok(Self {
            data: Cell::new(data),
            metadata,
            video: original_frame.video,
        })
    }

    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtcencodedvideoframe-type
    pub(crate) fn r#type(&self, _: &mut CallContext) -> WebIdlResult<EncodedVideoChunkType> {
        Ok(if self.video.is_key_frame {
            EncodedVideoChunkType::Key
        } else {
            EncodedVideoChunkType::Delta
        })
    }

    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtcencodedvideoframe-data
    pub(crate) fn data(&self, _: &mut CallContext) -> WebIdlResult<Gc<ArrayBuffer>> {
        Ok(self.data.get())
    }

    pub(crate) fn set_data(&self, _: &mut CallContext, value: Gc<ArrayBuffer>) -> WebIdlResult<()> {
        self.data.set(value);
        Ok(())
    }

    pub(crate) fn get_metadata(&self, _: &mut CallContext) -> WebIdlResult<RTCEncodedVideoFrameMetadata> {
        Ok(self.metadata.clone())
    }
}

/// The wrapper in the realm of a new RTCEncodedVideoFrame of the encoded frame, whose data the ArrayBuffer holds and
/// whose MIME type the string is, as the frame enters a script transform.
///
/// # Safety
///
/// The pointers must be the VM, a live realm and a live ArrayBuffer, and the MIME type the raw word of a string that
/// the call borrows.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_encoded_video_frame_create(
    vm: *mut c_void,
    realm: *mut c_void,
    data: *mut c_void,
    packet: &RTCEncodedVideoFramePacket,
    mime_type: usize,
) -> *mut c_void {
    // SAFETY: The caller passes the VM and a live realm.
    let (vm, realm) = unsafe { realm_arguments(vm, realm) };
    // SAFETY: The caller passes a live ArrayBuffer.
    let data = unsafe { Gc::<Object>::from_non_null(NonNull::new(data.cast()).expect("LibWeb passes the data")) }
        .downcast::<ArrayBuffer>()
        .expect("LibWeb passes an ArrayBuffer");
    let video = packet.video;
    let metadata = RTCEncodedVideoFrameMetadata {
        parent: RTCEncodedFrameMetadata {
            synchronization_source: Some(packet.ssrc),
            payload_type: Some(packet.payload_type),
            rtp_timestamp: Some(packet.rtp_timestamp),
            // SAFETY: The caller lends the string for the call.
            mime_type: Some(unsafe { Utf16String::from_raw_borrowed(mime_type) }),
            ..RTCEncodedFrameMetadata::default()
        },
        // https://w3c.github.io/webrtc-encoded-transform/#dom-rtcencodedvideoframemetadata-frameid
        // Only present for received frames if the Dependency Descriptor Header Extension is present.
        // NB: The backend negotiates no Dependency Descriptor, so the frames' own count is kept for sent frames alone.
        frame_id: (video.sender_pipeline != 0).then_some(video.frame_id),
        ..RTCEncodedVideoFrameMetadata::default()
    };
    let frame = allocate(vm, |_| RTCEncodedVideoFrame {
        data: Cell::new(data),
        metadata,
        video,
    });
    wrap(&CallContext::new(vm, realm), frame).as_ptr().cast()
}

/// The data of the RTCEncodedVideoFrame as it leaves a script transform, and what else the encoded frame carries,
/// where the fields of its metadata are zero if it has none.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_encoded_video_frame_packet(
    frame: &InterfaceCell,
    packet: &mut RTCEncodedVideoFramePacket,
) -> *mut c_void {
    let frame = frame.implementation::<RTCEncodedVideoFrame>();
    let metadata = &frame.metadata.parent;
    *packet = RTCEncodedVideoFramePacket {
        ssrc: metadata.synchronization_source.unwrap_or(0),
        payload_type: metadata.payload_type.unwrap_or(0),
        rtp_timestamp: metadata.rtp_timestamp.unwrap_or(0),
        video: frame.video,
    };
    frame.data.get().upcast::<Object>().as_ptr().cast()
}
