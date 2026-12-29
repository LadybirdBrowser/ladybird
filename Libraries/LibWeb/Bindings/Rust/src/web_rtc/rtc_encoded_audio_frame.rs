/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCEncodedAudioFrame, https://w3c.github.io/webrtc-encoded-transform/#rtcencodedaudioframe

use ak::Utf16String;
use libjs_rust::api::{ArrayBuffer, ArrayBufferShared, Gc, Object, Realm, RecordedCell, Trace, Value, Vm};

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::web_rtc::rtc_encoded_video_frame::{
    FrameData, RTCEncodedFrameMetadata, clone_frame_data, frame_data_bytes, frame_data_for_world_of_call,
    override_present_field,
};
use crate::web_rtc::rtc_rtp_script_transformer::RTCRtpScriptTransformer;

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
    data: RecordedCell<FrameData>,
    // [[metadata]]
    #[gc(untraced)]
    metadata: RTCEncodedAudioFrameMetadata,
}

impl Wrappable for RTCEncodedAudioFrame {}

impl RTCEncodedAudioFrame {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtcencodedaudioframe-rtcencodedaudioframe
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        original_frame: Ref<RTCEncodedAudioFrame>,
        options: RTCEncodedAudioFrameOptions,
    ) -> WebIdlResult<Self> {
        // 1. Let this.[[data]] be the result of CloneArrayBuffer(originalFrame.[[data]], 0,
        //    originalFrame.[[data]].[[ArrayBufferByteLength]]).
        let data = clone_frame_data(cx, original_frame.data.get().buffer())?;

        // 2. Let [[metadata]] represent the metadata associated with this newly constructed frame.
        //    2.1. Copy each field of originalFrame's [[metadata]] into this.[[metadata]].
        let mut metadata = original_frame.metadata.clone();
        //    2.2. For each field present in options.metadata, override this.[[metadata]] with a deep copy.
        if let Some(source) = &options.metadata {
            metadata.parent.override_present_fields(&source.parent);
            override_present_field(&mut metadata.sequence_number, source.sequence_number.as_ref());
            override_present_field(&mut metadata.audio_level, source.audio_level.as_ref());
        }

        Ok(Self {
            data: RecordedCell::new(FrameData::new(data)),
            metadata,
        })
    }

    pub(crate) fn data(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Gc<ArrayBuffer>> {
        Ok(frame_data_for_world_of_call(cx, self.data.get()))
    }

    pub(crate) fn set_data(&self, _: &BrandedCallContext<'_>, value: Gc<ArrayBuffer>) -> WebIdlResult<()> {
        self.data.set(FrameData::new(value));
        Ok(())
    }

    pub(crate) fn get_metadata(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCEncodedAudioFrameMetadata> {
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

fn read_optional<'a, 'vm, 'memory, T>(
    serialized: &mut SerializationReader<'a, 'vm, 'memory>,
    read: impl FnOnce(&mut SerializationReader<'a, 'vm, 'memory>) -> WebIdlResult<T>,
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
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        for_storage: bool,
    ) -> WebIdlResult<()> {
        // 1. If forStorage is true, then throw a DataCloneError.
        if for_storage {
            return Err(Exception::dom("DataCloneError", "RTCEncodedAudioFrame is not storable"));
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
        serialized.write_value(Value::from_object(self.data.get().buffer().upcast::<Object>()))
    }

    // https://w3c.github.io/webrtc-encoded-transform/#RTCEncodedAudioFrame-serialization
    fn deserialization_steps(_: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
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
                .map_err(|_| Exception::dom("DataCloneError", "Invalid RTCEncodedAudioFrame sequence number"))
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
            .ok_or_else(|| {
                Exception::dom(
                    "DataCloneError",
                    "RTCEncodedAudioFrame.[[data]] did not deserialize to an ArrayBuffer",
                )
            })?;

        Ok(Self {
            data: RecordedCell::new(FrameData::new(data)),
            metadata,
        })
    }
}

/// What a frame on its way through a script transform carries besides its data, as WebRTC/RTCEncodedAudioFrame.cpp
/// has it: the fields of an RTP packet.
#[repr(C)]
pub struct RTCEncodedAudioFramePacket {
    pub(crate) ssrc: u32,
    pub(crate) payload_type: u8,
    pub(crate) rtp_timestamp: u32,
    pub(crate) sequence_number: u16,
}

/// A new RTCEncodedAudioFrame of the payload of an RTP packet, whose data is a new ArrayBuffer of the bytes in the
/// realm, as the frame enters a script transform.
pub(crate) fn create_frame(
    vm: &Vm,
    realm: Gc<Realm>,
    payload: ak::Span<'_, u8>,
    packet: &RTCEncodedAudioFramePacket,
) -> Ref<RTCEncodedAudioFrame> {
    let data = ArrayBuffer::create_from_bytes(vm, realm, payload.as_slice(), ArrayBufferShared::No);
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
    allocate(vm, |_| RTCEncodedAudioFrame {
        data: RecordedCell::new(FrameData::new(data)),
        metadata,
    })
}

/// A new RTCEncodedAudioFrame whose data is a new ArrayBuffer of the bytes in the realm and whose metadata is empty, for
/// tests.
pub(crate) fn create_frame_of_bytes(vm: &Vm, realm: Gc<Realm>, bytes: &[u8]) -> Ref<RTCEncodedAudioFrame> {
    let data = ArrayBuffer::create_from_bytes(vm, realm, bytes, ArrayBufferShared::No);
    allocate(vm, |_| RTCEncodedAudioFrame {
        data: RecordedCell::new(FrameData::new(data)),
        metadata: RTCEncodedAudioFrameMetadata::default(),
    })
}

/// Enqueues a new RTCEncodedAudioFrame of the payload of an RTP packet, whose data is a new ArrayBuffer of the bytes in
/// the realm of the transformer, into the readable of the transformer, as the frame enters a script transform. Returns
/// whether that did not throw.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_encoded_audio_frame_enqueue(
    transformer: &InterfaceCell,
    payload: ak::Span<'_, u8>,
    packet: &RTCEncodedAudioFramePacket,
) -> bool {
    let vm = transformer.vm();
    let transformer = transformer.implementation::<RTCRtpScriptTransformer>();
    transformer.enqueue_encoded_frame(vm, create_frame(vm, transformer.realm(), payload, packet))
}

/// The fields of the RTP packet of the RTCEncodedAudioFrame as it leaves a script transform, which are zero where its
/// metadata has none, and the bytes of its data, which stay valid until script runs or the garbage collector does.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_encoded_audio_frame_packet(
    frame: &InterfaceCell,
    packet: &mut RTCEncodedAudioFramePacket,
    data: &mut ak::Span<'static, u8>,
) {
    let frame = frame.implementation::<RTCEncodedAudioFrame>();
    let metadata = &frame.metadata;
    *packet = RTCEncodedAudioFramePacket {
        ssrc: metadata.parent.synchronization_source.unwrap_or(0),
        payload_type: metadata.parent.payload_type.unwrap_or(0),
        rtp_timestamp: metadata.parent.rtp_timestamp.unwrap_or(0),
        sequence_number: metadata.sequence_number.unwrap_or(0).cast_unsigned(),
    };
    *data = frame_data_bytes(frame.data.get().buffer());
}
