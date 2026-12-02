/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCEncodedAudioFrame, https://w3c.github.io/webrtc-encoded-transform/#rtcencodedaudioframe

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{ArrayBuffer, Gc, Object, Trace, Value, clone_array_buffer};

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, realm_arguments, wrap};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::web_rtc::rtc_encoded_video_frame::RTCEncodedFrameMetadata;

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-rtcencodedaudioframemetadata
#[derive(Clone, Default)]
pub(crate) struct RTCEncodedAudioFrameMetadata {
    pub(crate) parent: RTCEncodedFrameMetadata,
    pub(crate) audio_level: Option<f64>,
    pub(crate) sequence_number: Option<i16>,
}

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-rtcencodedaudioframeoptions
pub(crate) struct RTCEncodedAudioFrameOptions {
    pub(crate) metadata: Option<RTCEncodedAudioFrameMetadata>,
}

// https://w3c.github.io/webrtc-encoded-transform/#rtcencodedaudioframe
#[derive(Trace)]
pub(crate) struct RTCEncodedAudioFrame {
    // [[data]]
    data: Cell<Gc<ArrayBuffer>>,
    // [[metadata]]
    #[gc(untraced)]
    metadata: RTCEncodedAudioFrameMetadata,
}

impl Wrappable for RTCEncodedAudioFrame {}

fn data_clone_error(message: &[u8]) -> Exception {
    Exception::Dom("DataCloneError", Utf16String::from_ascii(message))
}

/// Overrides each field of the metadata that the source has.
fn override_present_fields<T: Clone>(field: &mut Option<T>, source: Option<&T>) {
    if let Some(source) = source {
        *field = Some(source.clone());
    }
}

impl RTCEncodedAudioFrame {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtcencodedaudioframe-rtcencodedaudioframe
    pub(crate) fn construct(
        cx: &mut CallContext,
        original_frame: Ref<RTCEncodedAudioFrame>,
        options: RTCEncodedAudioFrameOptions,
    ) -> WebIdlResult<Self> {
        // 1. Let this.[[data]] be the result of CloneArrayBuffer(originalFrame.[[data]], 0,
        //    originalFrame.[[data]].[[ArrayBufferByteLength]]).
        let original_data = original_frame.data.get();
        // AD-HOC: CloneArrayBuffer is given a buffer that isn't detached, which script can do to a frame's data.
        if original_data.is_detached() {
            return Err(Exception::TypeError(Utf16String::from_ascii(
                b"The frame's data is detached",
            )));
        }
        let data = clone_array_buffer(cx.vm(), original_data, 0, original_data.byte_length())?;

        // 2. Let [[metadata]] represent the metadata associated with this newly constructed frame.
        //    2.1. Copy each field of originalFrame's [[metadata]] into this.[[metadata]].
        let mut metadata = original_frame.metadata.clone();
        //    2.2. For each field present in options.metadata, override this.[[metadata]] with a deep copy.
        if let Some(source) = &options.metadata {
            let (fields, source_fields) = (&mut metadata.parent, &source.parent);
            override_present_fields(
                &mut fields.synchronization_source,
                source_fields.synchronization_source.as_ref(),
            );
            override_present_fields(&mut fields.payload_type, source_fields.payload_type.as_ref());
            override_present_fields(
                &mut fields.contributing_sources,
                source_fields.contributing_sources.as_ref(),
            );
            override_present_fields(&mut fields.rtp_timestamp, source_fields.rtp_timestamp.as_ref());
            override_present_fields(&mut fields.receive_time, source_fields.receive_time.as_ref());
            override_present_fields(&mut fields.capture_time, source_fields.capture_time.as_ref());
            override_present_fields(
                &mut fields.sender_capture_time_offset,
                source_fields.sender_capture_time_offset.as_ref(),
            );
            override_present_fields(&mut fields.mime_type, source_fields.mime_type.as_ref());
            override_present_fields(&mut metadata.sequence_number, source.sequence_number.as_ref());
            override_present_fields(&mut metadata.audio_level, source.audio_level.as_ref());
        }

        Ok(Self {
            data: Cell::new(data),
            metadata,
        })
    }

    pub(crate) fn data(&self, _: &mut CallContext) -> WebIdlResult<Gc<ArrayBuffer>> {
        Ok(self.data.get())
    }

    pub(crate) fn set_data(&self, _: &mut CallContext, value: Gc<ArrayBuffer>) -> WebIdlResult<()> {
        self.data.set(value);
        Ok(())
    }

    pub(crate) fn get_metadata(&self, _: &mut CallContext) -> WebIdlResult<RTCEncodedAudioFrameMetadata> {
        Ok(self.metadata.clone())
    }
}

fn write_optional<'a, 'memory, T: Copy>(
    serialized: &mut SerializationWriter<'a, 'memory>,
    value: Option<T>,
    write: impl FnOnce(&mut SerializationWriter<'a, 'memory>, T),
) {
    serialized.write_bool(value.is_some());
    if let Some(value) = value {
        write(serialized, value);
    }
}

fn read_optional<'a, 'memory, T>(
    serialized: &mut SerializationReader<'a, 'memory>,
    read: impl FnOnce(&mut SerializationReader<'a, 'memory>) -> WebIdlResult<T>,
) -> WebIdlResult<Option<T>> {
    if serialized.read_bool()? {
        Ok(Some(read(serialized)?))
    } else {
        Ok(None)
    }
}

impl Serializable for RTCEncodedAudioFrame {
    // https://w3c.github.io/webrtc-encoded-transform/#RTCEncodedAudioFrame-serialization
    fn serialization_steps(
        &self,
        _: &mut CallContext,
        serialized: &mut SerializationWriter,
        for_storage: bool,
    ) -> WebIdlResult<()> {
        // 1. If forStorage is true, then throw a DataCloneError.
        if for_storage {
            return Err(data_clone_error(b"RTCEncodedAudioFrame is not storable"));
        }

        // 2. Set serialized.[[metadata]] to an internal representation of value's metadata.
        let metadata = &self.metadata;
        let fields = &metadata.parent;
        write_optional(
            serialized,
            fields.synchronization_source,
            SerializationWriter::write_u32,
        );
        write_optional(serialized, fields.payload_type, SerializationWriter::write_u8);
        serialized.write_bool(fields.contributing_sources.is_some());
        if let Some(sources) = &fields.contributing_sources {
            serialized.write_u64(sources.len() as u64);
            for source in sources {
                serialized.write_u32(*source);
            }
        }
        write_optional(serialized, fields.rtp_timestamp, SerializationWriter::write_u32);
        write_optional(serialized, fields.receive_time, SerializationWriter::write_f64);
        write_optional(serialized, fields.capture_time, SerializationWriter::write_f64);
        write_optional(
            serialized,
            fields.sender_capture_time_offset,
            SerializationWriter::write_f64,
        );
        serialized.write_bool(fields.mime_type.is_some());
        if let Some(mime_type) = &fields.mime_type {
            serialized.write_utf16_string(mime_type);
        }
        write_optional(serialized, metadata.sequence_number, |serialized, sequence_number| {
            serialized.write_i32(i32::from(sequence_number));
        });
        write_optional(serialized, metadata.audio_level, SerializationWriter::write_f64);

        // 3. Set serialized.[[data]] to the sub-serialization of value.[[data]].
        serialized.write_value(Value::from_object(self.data.get().upcast::<Object>()))
    }

    // https://w3c.github.io/webrtc-encoded-transform/#RTCEncodedAudioFrame-serialization
    fn deserialization_steps(_: &mut CallContext, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        // 1. Set value's metadata to the platform object representation of serialized.[[metadata]].
        let synchronization_source = read_optional(serialized, SerializationReader::read_u32)?;
        let payload_type = read_optional(serialized, SerializationReader::read_u8)?;
        let contributing_sources = read_optional(serialized, |serialized| {
            let count = serialized.read_u64()?;
            let mut sources = Vec::new();
            for _ in 0..count {
                sources.push(serialized.read_u32()?);
            }
            Ok(sources)
        })?;
        let rtp_timestamp = read_optional(serialized, SerializationReader::read_u32)?;
        let receive_time = read_optional(serialized, SerializationReader::read_f64)?;
        let capture_time = read_optional(serialized, SerializationReader::read_f64)?;
        let sender_capture_time_offset = read_optional(serialized, SerializationReader::read_f64)?;
        let mime_type = read_optional(serialized, SerializationReader::read_utf16_string)?;
        let sequence_number = read_optional(serialized, |serialized| {
            i16::try_from(serialized.read_i32()?)
                .map_err(|_| data_clone_error(b"Invalid RTCEncodedAudioFrame sequence number"))
        })?;
        let audio_level = read_optional(serialized, SerializationReader::read_f64)?;
        let metadata = RTCEncodedAudioFrameMetadata {
            parent: RTCEncodedFrameMetadata {
                capture_time,
                contributing_sources,
                mime_type,
                payload_type,
                receive_time,
                rtp_timestamp,
                sender_capture_time_offset,
                synchronization_source,
            },
            audio_level,
            sequence_number,
        };

        // 2. Set value.[[data]] to the sub-deserialization of serialized.[[data]].
        let data = serialized.read_value()?;
        let data = data
            .is_object()
            .then(|| data.as_object())
            .and_then(|object| object.downcast::<ArrayBuffer>())
            .ok_or_else(|| data_clone_error(b"RTCEncodedAudioFrame.[[data]] did not deserialize to an ArrayBuffer"))?;

        Ok(Self {
            data: Cell::new(data),
            metadata,
        })
    }
}

/// What a frame on its way through a script transform carries besides its data, as WebRTC/RTCEncodedAudioFrame.cpp
/// has it: the fields of an RTP packet.
#[repr(C)]
pub struct RTCEncodedAudioFramePacket {
    ssrc: u32,
    payload_type: u8,
    rtp_timestamp: u32,
    sequence_number: u16,
}

/// The wrapper in the realm of a new RTCEncodedAudioFrame of the payload of an RTP packet, which the ArrayBuffer holds,
/// as the frame enters a script transform.
///
/// # Safety
///
/// The pointers must be the VM, a live realm and a live ArrayBuffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_encoded_audio_frame_create(
    vm: *mut c_void,
    realm: *mut c_void,
    data: *mut c_void,
    packet: &RTCEncodedAudioFramePacket,
) -> *mut c_void {
    // SAFETY: The caller passes the VM and a live realm.
    let (vm, realm) = unsafe { realm_arguments(vm, realm) };
    // SAFETY: The caller passes a live ArrayBuffer.
    let data = unsafe { Gc::<Object>::from_non_null(NonNull::new(data.cast()).expect("LibWeb passes the data")) }
        .downcast::<ArrayBuffer>()
        .expect("LibWeb passes an ArrayBuffer");
    let metadata = RTCEncodedAudioFrameMetadata {
        parent: RTCEncodedFrameMetadata {
            synchronization_source: Some(packet.ssrc),
            payload_type: Some(packet.payload_type),
            rtp_timestamp: Some(packet.rtp_timestamp),
            mime_type: Some(Utf16String::from_ascii(b"audio/opus")),
            ..RTCEncodedFrameMetadata::default()
        },
        // NB: sequenceNumber is a signed 16-bit integer, and the RTP sequence number an unsigned one of its bits.
        sequence_number: Some(packet.sequence_number.cast_signed()),
        ..RTCEncodedAudioFrameMetadata::default()
    };
    let frame = allocate(vm, |_| RTCEncodedAudioFrame {
        data: Cell::new(data),
        metadata,
    });
    wrap(&CallContext::new(vm, realm), frame).as_ptr().cast()
}

/// The data of the RTCEncodedAudioFrame as it leaves a script transform, and the fields of its RTP packet, which are
/// zero where its metadata has none.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_encoded_audio_frame_packet(
    frame: &InterfaceCell,
    packet: &mut RTCEncodedAudioFramePacket,
) -> *mut c_void {
    let frame = frame.implementation::<RTCEncodedAudioFrame>();
    let metadata = &frame.metadata;
    *packet = RTCEncodedAudioFramePacket {
        ssrc: metadata.parent.synchronization_source.unwrap_or(0),
        payload_type: metadata.parent.payload_type.unwrap_or(0),
        rtp_timestamp: metadata.parent.rtp_timestamp.unwrap_or(0),
        sequence_number: metadata.sequence_number.unwrap_or(0).cast_unsigned(),
    };
    frame.data.get().upcast::<Object>().as_ptr().cast()
}
