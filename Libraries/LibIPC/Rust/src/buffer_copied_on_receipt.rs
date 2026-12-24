/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcore_rust::anonymous_buffer::AnonymousBuffer;

use crate::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

/// `IPC::BufferCopiedOnReceipt`: a shared buffer that its receiver decodes into a copy of its own, as the sender can
/// still write to the buffer it sent.
pub struct BufferCopiedOnReceipt {
    /// None for a buffer that is empty, too large, or could not be copied. That fails the one request, not the whole
    /// connection.
    pub bytes: Option<Vec<u8>>,
}

/// A receiver does not copy a buffer that is larger than this.
const MAX_SIZE: u64 = 1 << 30;

impl Encode for BufferCopiedOnReceipt {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let buffer = match &self.bytes {
            Some(bytes) => AnonymousBuffer::create_immutable(bytes).map_err(EncodeError::Attachment)?,
            None => AnonymousBuffer::empty(),
        };
        encoder.encode_owned(buffer)
    }
}

impl Decode for BufferCopiedOnReceipt {
    const MIN_ENCODED_SIZE: usize = AnonymousBuffer::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let buffer: AnonymousBuffer = decoder.decode()?;
        let has_bytes = (1..=MAX_SIZE).contains(&buffer.size());
        Ok(Self {
            // Mapping the buffer keeps the sender from making it smaller during the copy.
            bytes: has_bytes
                .then(|| buffer.map_read_only().ok()?.try_to_vec().ok())
                .flatten(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(buffer: AnonymousBuffer) -> BufferCopiedOnReceipt {
        let mut encoder = Encoder::new();
        encoder.encode_owned(buffer).unwrap();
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
        assert_eq!(received.bytes.unwrap(), b"abc");
    }

    #[test]
    fn a_buffer_that_cannot_be_copied_arrives_without_bytes() {
        assert!(send(AnonymousBuffer::empty()).bytes.is_none());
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
            assert!(send(lying).bytes.is_none());
        }
    }
}
