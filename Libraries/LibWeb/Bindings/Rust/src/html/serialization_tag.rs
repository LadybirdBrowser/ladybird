/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libwebcommon_rust::html::serialization_records::SerializationType;

/// HTML::ValueTag, the tags of the values of a record, which are part of the stable storage serialization format.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum ValueTag {
    UndefinedPrimitive = 1,
    NullPrimitive = 2,
    BooleanPrimitive = 3,
    NumberPrimitive = 4,
    StringPrimitive = 5,
    BigIntPrimitive = 6,
    BooleanObject = 7,
    NumberObject = 8,
    StringObject = 9,
    BigIntObject = 10,
    DateObject = 11,
    RegExpObject = 12,
    MapObject = 13,
    SetObject = 14,
    ArrayObject = 15,
    ErrorObject = 16,
    Object = 17,
    ObjectReference = 18,
    GrowableSharedArrayBuffer = 19,
    SharedArrayBuffer = 20,
    ResizeableArrayBuffer = 21,
    ArrayBuffer = 22,
    ArrayBufferView = 23,
    SerializableObject = 24,
    Int32Primitive = 25,
    EndObject = 0xFF,
}

impl ValueTag {
    pub(super) fn decodable_from(raw_tag: u8, format: SerializationType) -> Option<Self> {
        Some(match raw_tag {
            1 => Self::UndefinedPrimitive,
            2 => Self::NullPrimitive,
            3 => Self::BooleanPrimitive,
            4 => Self::NumberPrimitive,
            5 => Self::StringPrimitive,
            6 => Self::BigIntPrimitive,
            7 => Self::BooleanObject,
            8 => Self::NumberObject,
            9 => Self::StringObject,
            10 => Self::BigIntObject,
            11 => Self::DateObject,
            12 => Self::RegExpObject,
            13 => Self::MapObject,
            14 => Self::SetObject,
            15 => Self::ArrayObject,
            16 => Self::ErrorObject,
            17 => Self::Object,
            18 => Self::ObjectReference,
            19 if format == SerializationType::Ipc => Self::GrowableSharedArrayBuffer,
            20 if format == SerializationType::Ipc => Self::SharedArrayBuffer,
            21 => Self::ResizeableArrayBuffer,
            22 => Self::ArrayBuffer,
            23 => Self::ArrayBufferView,
            24 => Self::SerializableObject,
            25 => Self::Int32Primitive,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{SerializationType, ValueTag};

    #[test]
    fn storage_records_cannot_refer_to_shared_buffers() {
        use libwebcommon_rust::html::serialization_records::{RecordDecoder, RecordEncoder};

        for tag in [ValueTag::SharedArrayBuffer, ValueTag::GrowableSharedArrayBuffer] {
            let mut record = RecordEncoder::new(SerializationType::Storage);
            record.encode_u8(tag as u8);
            let reader = RecordDecoder::new(SerializationType::Storage, record.bytes()).unwrap();
            assert!(ValueTag::decodable_from(reader.decode_u8().unwrap(), reader.serialization_type()).is_none());
            assert!(ValueTag::decodable_from(tag as u8, SerializationType::Ipc) == Some(tag));
        }
    }
}
