/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcore_rust::anonymous_buffer::AnonymousBuffer;

use crate::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

/// `IPC::BufferCopiedOnReceipt`: a shared buffer that its receiver decodes into a copy of its own, as the sender can
/// still write to the buffer it sent.
pub enum BufferCopiedOnReceipt {
    ToSend(AnonymousBuffer),
    Received(Option<Vec<u8>>),
}

impl BufferCopiedOnReceipt {
    /// The copy, or None for a buffer that is empty, too large, or could not be copied. That fails the one request, not the
    /// whole connection.
    pub fn into_received_bytes(self) -> Option<Vec<u8>> {
        match self {
            Self::ToSend(_) => None,
            Self::Received(bytes) => bytes,
        }
    }
}

/// A receiver does not copy a buffer that is larger than this.
const MAX_SIZE: u64 = 1 << 30;

impl Encode for BufferCopiedOnReceipt {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        match self {
            Self::ToSend(buffer) => encoder.encode(buffer),
            Self::Received(_) => Err(EncodeError::InvalidValue("a copy of a buffer that was received")),
        }
    }
}

impl Decode for BufferCopiedOnReceipt {
    const MIN_ENCODED_SIZE: usize = AnonymousBuffer::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let buffer: AnonymousBuffer = decoder.decode()?;
        let has_bytes = (1..=MAX_SIZE).contains(&buffer.size());
        // Mapping the buffer keeps the sender from making it smaller during the copy.
        let copy = || buffer.map_read_only().ok()?.try_to_vec().ok();
        Ok(Self::Received(has_bytes.then(copy).flatten()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(buffer: AnonymousBuffer) -> BufferCopiedOnReceipt {
        let mut encoder = Encoder::new();
        encoder.encode(&BufferCopiedOnReceipt::ToSend(buffer)).unwrap();
        let (bytes, attachments) = encoder.finish();
        Decoder::new(&bytes, attachments).decode().unwrap()
    }

    #[test]
    fn the_receiver_does_not_see_what_the_sender_writes_afterwards() {
        let buffer = AnonymousBuffer::create(3).unwrap();
        let mapping = buffer.map_read_write().unwrap();
        mapping.copy_from(0, b"abc").unwrap();
        let received = send(buffer);
        mapping.copy_from(0, b"xyz").unwrap();
        assert_eq!(received.into_received_bytes().unwrap(), b"abc");
    }

    #[test]
    fn a_buffer_that_cannot_be_copied_arrives_without_bytes() {
        assert!(send(AnonymousBuffer::empty()).into_received_bytes().is_none());
        let AnonymousBuffer {
            shared_memory: Some((size, handle)),
        } = AnonymousBuffer::create(4096).unwrap()
        else {
            panic!("a created buffer has memory");
        };
        for claimed_size in [size + (1 << 20), MAX_SIZE + 1] {
            let lying = AnonymousBuffer {
                shared_memory: Some((claimed_size, handle.try_clone().unwrap())),
            };
            assert!(send(lying).into_received_bytes().is_none());
        }
    }
}
