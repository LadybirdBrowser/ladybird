/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryHandle};

use crate::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder, File};

impl From<SharedMemoryHandle> for File {
    fn from(handle: SharedMemoryHandle) -> Self {
        #[cfg(windows)]
        let handle = handle.into();
        Self(handle)
    }
}

impl File {
    pub fn into_shared_memory(self) -> Result<SharedMemoryHandle, DecodeError> {
        let Self(handle) = self;
        #[cfg(windows)]
        if handle.is_socket() {
            return Err(DecodeError::InvalidValue("anonymous buffer handle"));
        }
        #[cfg(windows)]
        let handle = SharedMemoryHandle::from(std::fs::File::from(handle));
        Ok(handle)
    }
}

/// `Core::AnonymousBuffer` goes as its size and a descriptor of its shared memory, or as nothing for a buffer that
/// holds nothing. The size that arrives is the sender's claim, which mapping the buffer checks.
impl Encode for AnonymousBuffer {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.shared_memory.is_some())?;
        if let Some((size, handle)) = &self.shared_memory {
            encoder.encode(size)?;
            encoder.encode_owned(File::from(handle.try_clone().map_err(EncodeError::Attachment)?))?;
        }
        Ok(())
    }

    fn encode_owned(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.shared_memory.is_some())?;
        if let Some((size, handle)) = self.shared_memory {
            encoder.encode(&size)?;
            encoder.encode_owned(File::from(handle))?;
        }
        Ok(())
    }
}

impl Decode for AnonymousBuffer {
    const MIN_ENCODED_SIZE: usize = size_of::<bool>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        if !decoder.decode::<bool>()? {
            return Ok(Self::empty());
        }
        let size = decoder.decode()?;
        let handle = decoder.decode::<File>()?.into_shared_memory()?;
        Ok(Self {
            shared_memory: Some((size, handle)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcore_rust::anonymous_buffer::OutOfBounds;

    fn send(buffer: AnonymousBuffer) -> AnonymousBuffer {
        let mut encoder = Encoder::new();
        encoder.encode_owned(buffer).unwrap();
        let (bytes, attachments) = encoder.finish();
        Decoder::new(&bytes, attachments).decode().unwrap()
    }

    #[test]
    fn what_is_written_to_a_buffer_is_read_where_it_arrives() {
        let buffer = AnonymousBuffer::create(10_000).unwrap();
        let writable = buffer.map_read_write().unwrap();
        assert_eq!(writable.to_vec(), vec![0; 10_000]);
        writable.copy_from(9_995, b"hello").unwrap();

        let received = send(buffer);
        assert_eq!(received.size(), 10_000);
        let readable = received.map_read_only().unwrap();
        assert_eq!(readable.len(), 10_000);
        let mut bytes = [0; 5];
        readable.copy_to(9_995, &mut bytes).unwrap();
        assert_eq!(&bytes, b"hello");

        writable.copy_from(0, b"!").unwrap();
        let mut first_byte = [0];
        readable.copy_to(0, &mut first_byte).unwrap();
        assert_eq!(&first_byte, b"!");
    }

    #[test]
    fn a_buffer_that_is_sent_by_reference_shares_its_memory() {
        let buffer = AnonymousBuffer::create(16).unwrap();
        let mut encoder = Encoder::new();
        encoder.encode(&buffer).unwrap();
        let (bytes, attachments) = encoder.finish();
        let received: AnonymousBuffer = Decoder::new(&bytes, attachments).decode().unwrap();

        buffer.map_read_write().unwrap().copy_from(3, b"x").unwrap();
        assert_eq!(received.size(), 16);
        assert_eq!(received.map_read_only().unwrap().to_vec()[3], b'x');
    }

    #[test]
    fn a_buffer_that_claims_more_memory_than_it_has_is_not_mapped() {
        let AnonymousBuffer {
            shared_memory: Some((size, handle)),
        } = AnonymousBuffer::create(4096).unwrap()
        else {
            panic!("a created buffer has memory");
        };
        // The system rounds the memory up to whole pages, so the claim goes well past them.
        let lying = send(AnonymousBuffer {
            shared_memory: Some((size + (1 << 20), handle)),
        });
        let error = lying.map_read_only().err().unwrap();
        #[cfg(unix)]
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        #[cfg(windows)]
        assert!(error.raw_os_error().is_some());
        assert!(lying.map_read_write().is_err());
    }

    #[test]
    fn a_buffer_that_holds_nothing_arrives_holding_nothing() {
        let buffer = send(AnonymousBuffer::empty());
        assert!(buffer.shared_memory.is_none());
        let mapping = buffer.map_read_write().unwrap();
        assert!(mapping.is_empty());
        assert_eq!(mapping.copy_from(0, &[1]), Err(OutOfBounds));
    }
}
