/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::media_stream::{MediaStreamCursor, MediaStreamCursorControl, NoMediaStreamCursorControl, StreamSeekMode};
use std::sync::{Arc, LazyLock};

static NO_CONTROL: LazyLock<Arc<NoMediaStreamCursorControl>> = LazyLock::new(|| Arc::new(NoMediaStreamCursorControl));

pub struct ReadonlyBytesCursor<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> ReadonlyBytesCursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }
}

impl MediaStreamCursor for ReadonlyBytesCursor<'_> {
    fn set_is_blocking(&mut self, _: bool) {}

    fn seek(&mut self, offset: i64, mode: StreamSeekMode) -> DecoderErrorOr<()> {
        let target_position = match mode {
            StreamSeekMode::SetPosition => offset as usize,
            StreamSeekMode::FromCurrentPosition => self.position.wrapping_add(offset as usize),
            StreamSeekMode::FromEndPosition => self.data.len().wrapping_add(offset as usize),
        };
        if target_position > self.data.len() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "End of buffer",
            ));
        }

        self.position = target_position;
        Ok(())
    }

    fn read_into(&mut self, bytes: &mut [u8]) -> DecoderErrorOr<usize> {
        if self.position >= self.data.len() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "End of buffer",
            ));
        }

        let to_read = bytes.len().min(self.data.len().wrapping_sub(self.position));
        bytes[..to_read].copy_from_slice(&self.data[self.position..self.position.wrapping_add(to_read)]);
        self.position = self.position.wrapping_add(to_read);
        assert!(self.position <= self.data.len());
        Ok(to_read)
    }

    fn read_bytes(&mut self, size: usize) -> DecoderErrorOr<Box<[u8]>> {
        if size == 0 {
            return Ok(Box::default());
        }

        if self.position >= self.data.len() || size > self.data.len().wrapping_sub(self.position) {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "End of buffer",
            ));
        }

        let mut buffer = Vec::new();
        crate::decoder_try_alloc!(buffer.try_reserve_exact(size));
        buffer.extend_from_slice(&self.data[self.position..self.position.wrapping_add(size)]);
        self.position = self.position.wrapping_add(size);
        Ok(buffer.into_boxed_slice())
    }

    fn read_and_discard(&mut self, size: usize) -> DecoderErrorOr<()> {
        if self.position > self.data.len() || size > self.data.len().wrapping_sub(self.position) {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::EndOfStream,
                "End of buffer",
            ));
        }

        self.position = self.position.wrapping_add(size);
        Ok(())
    }

    fn position(&self) -> usize {
        self.position
    }

    fn size(&self) -> Option<u64> {
        Some(self.data.len() as u64)
    }

    fn blocking_size(&self) -> usize {
        self.data.len()
    }

    fn control(&self) -> Arc<dyn MediaStreamCursorControl> {
        NO_CONTROL.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_stream::{Endianness, MediaStreamCursorExtensions};

    fn is_end_of_stream<T>(result: &DecoderErrorOr<T>) -> bool {
        matches!(result, Err(error) if error.category() == DecoderErrorCategory::EndOfStream)
    }

    #[test]
    fn bytes_are_read_in_order_up_to_the_end() {
        let data = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let mut cursor = ReadonlyBytesCursor::new(&data);
        assert_eq!(cursor.size(), Some(10));
        assert_eq!(cursor.blocking_size(), 10);

        let mut bytes = [0; 4];
        assert_eq!(cursor.read_into(&mut bytes).unwrap(), 4);
        assert_eq!(bytes, [1, 2, 3, 4]);
        assert_eq!(cursor.position(), 4);

        assert_eq!(&*cursor.read_bytes(2).unwrap(), [5, 6]);
        assert!(cursor.read_bytes(0).unwrap().is_empty());
        assert!(is_end_of_stream(&cursor.read_bytes(5)));
        assert_eq!(cursor.position(), 6);

        cursor.read_and_discard(1).unwrap();
        assert!(is_end_of_stream(&cursor.read_and_discard(4)));

        let mut bytes = [0; 8];
        assert_eq!(cursor.read_into(&mut bytes).unwrap(), 3);
        assert_eq!(bytes[..3], [8, 9, 10]);
        assert!(is_end_of_stream(&cursor.read_into(&mut bytes)));
        cursor.read_and_discard(0).unwrap();
    }

    #[test]
    fn seeks_stay_within_the_data() {
        let data = [0u8; 10];
        let mut cursor = ReadonlyBytesCursor::new(&data);
        cursor.seek(10, StreamSeekMode::SetPosition).unwrap();
        assert_eq!(cursor.position(), 10);
        assert!(is_end_of_stream(&cursor.seek(11, StreamSeekMode::SetPosition)));
        assert!(is_end_of_stream(&cursor.seek(-1, StreamSeekMode::SetPosition)));
        cursor.seek(-4, StreamSeekMode::FromCurrentPosition).unwrap();
        assert_eq!(cursor.position(), 6);
        cursor.skip(2).unwrap();
        assert_eq!(cursor.position(), 8);
        assert!(is_end_of_stream(&cursor.skip(3)));
        assert!(is_end_of_stream(&cursor.skip(-9)));
        cursor.seek(-10, StreamSeekMode::FromEndPosition).unwrap();
        assert_eq!(cursor.position(), 0);
        assert!(is_end_of_stream(&cursor.seek(1, StreamSeekMode::FromEndPosition)));
        cursor.seek_to_position(3).unwrap();
        assert_eq!(cursor.position(), 3);
    }

    #[test]
    fn values_are_read_in_the_endianness_asked_for() {
        let data = [0x01u8, 0x02, 0x03, 0x04, 0x05, 0x06, 0xff];
        let mut cursor = ReadonlyBytesCursor::new(&data);
        assert_eq!(cursor.read_value::<u16>(Endianness::Big).unwrap(), 0x0102);
        assert_eq!(cursor.read_value::<u32>(Endianness::Little).unwrap(), 0x0605_0403);
        assert_eq!(cursor.read_value::<i8>(Endianness::Host).unwrap(), -1);
        assert!(is_end_of_stream(&cursor.read_value::<u8>(Endianness::Big)));

        cursor.seek_to_position(5).unwrap();
        let result = cursor.read_value::<u32>(Endianness::Big);
        assert!(matches!(result, Err(error) if error.category() == DecoderErrorCategory::Corrupted));
    }
}
