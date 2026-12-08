/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoder_error::{DecoderError, DecoderErrorOr};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ReadBlocked {
    No,
    Yes,
}

pub type ReadBlockedChangeHandler = Box<dyn FnMut(ReadBlocked) + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamSeekMode {
    SetPosition,
    FromCurrentPosition,
    FromEndPosition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Endianness {
    Host,
    Big,
    Little,
}

pub trait StreamInteger: Copy {
    const SIZE: usize;

    fn from_host_bytes(bytes: &[u8]) -> Self;
    fn from_big_endian_bytes(bytes: &[u8]) -> Self;
    fn from_little_endian_bytes(bytes: &[u8]) -> Self;
}

macro_rules! impl_stream_integer {
    ($($type:ty),*) => {
        $(
            impl StreamInteger for $type {
                const SIZE: usize = size_of::<$type>();

                fn from_host_bytes(bytes: &[u8]) -> Self {
                    <$type>::from_ne_bytes(bytes.try_into().unwrap())
                }

                fn from_big_endian_bytes(bytes: &[u8]) -> Self {
                    <$type>::from_be_bytes(bytes.try_into().unwrap())
                }

                fn from_little_endian_bytes(bytes: &[u8]) -> Self {
                    <$type>::from_le_bytes(bytes.try_into().unwrap())
                }
            }
        )*
    };
}

impl_stream_integer!(u8, u16, u32, u64, i8, i16, i32, i64);

// What other threads may do to a cursor while the thread that owns it reads from it.
pub trait MediaStreamCursorControl: Send + Sync {
    fn abort(&self) {}
    fn reset_abort(&self) {}
    fn is_aborted(&self) -> bool {
        false
    }

    // The handler may be invoked while the stream's lock is held, so it must not call back into the stream.
    fn set_blocked_change_handler(&self, _handler: Option<ReadBlockedChangeHandler>) {}
}

pub struct NoMediaStreamCursorControl;

impl MediaStreamCursorControl for NoMediaStreamCursorControl {}

pub trait MediaStreamCursor: Send {
    fn set_is_blocking(&mut self, is_blocking: bool);

    fn seek(&mut self, offset: i64, mode: StreamSeekMode) -> DecoderErrorOr<()>;
    fn read_into(&mut self, bytes: &mut [u8]) -> DecoderErrorOr<usize>;
    fn read_bytes(&mut self, size: usize) -> DecoderErrorOr<Box<[u8]>>;
    // Advances past the bytes once they are all present without copying anything.
    fn read_and_discard(&mut self, size: usize) -> DecoderErrorOr<()>;
    fn position(&self) -> usize;
    fn size(&self) -> Option<u64>;
    // Waits for the size of the stream to become known. Only for callers with no way to express an
    // unknown size, since a stream that never announces one leaves this waiting.
    fn blocking_size(&self) -> usize;

    fn read_until_filled(&mut self, buffer: &mut [u8]) -> DecoderErrorOr<()> {
        let bytes_read = self.read_into(buffer)?;
        if bytes_read != buffer.len() {
            return Err(DecoderError::corrupted("Unexpected end of stream"));
        }
        Ok(())
    }

    fn seek_to_position(&mut self, position: usize) -> DecoderErrorOr<()> {
        let Ok(position) = i64::try_from(position) else {
            return Err(DecoderError::corrupted("Seek position is too large"));
        };
        self.seek(position, StreamSeekMode::SetPosition)
    }

    fn skip(&mut self, bytes: i64) -> DecoderErrorOr<()> {
        self.seek(bytes, StreamSeekMode::FromCurrentPosition)
    }

    fn control(&self) -> Arc<dyn MediaStreamCursorControl>;
}

pub type SharedCursor<'a> = &'a mut (dyn MediaStreamCursor + 'static);

pub trait MediaStreamCursorExtensions: MediaStreamCursor {
    fn read_value<T: StreamInteger>(&mut self, endianness: Endianness) -> DecoderErrorOr<T> {
        let mut value = [0u8; 8];
        let value = &mut value[..T::SIZE];
        self.read_until_filled(value)?;
        Ok(match endianness {
            Endianness::Host => T::from_host_bytes(value),
            Endianness::Big => T::from_big_endian_bytes(value),
            Endianness::Little => T::from_little_endian_bytes(value),
        })
    }
}

impl<Cursor: MediaStreamCursor + ?Sized> MediaStreamCursorExtensions for Cursor {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ByteRange {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Availability {
    pub byte_ranges: Vec<ByteRange>,
    pub expected_size: Option<u64>,
    pub is_closed: bool,
}

impl Availability {
    pub fn all_bytes_are_available(&self) -> bool {
        let Some(expected_size) = self.expected_size else {
            return false;
        };
        let mut end: u64 = 0;
        for range in &self.byte_ranges {
            if range.start as u64 > end {
                return false;
            }
            end = end.max(range.end as u64);
        }
        end >= expected_size
    }

    pub fn closing_bytes_are_available(&self) -> bool {
        self.is_closed
            && self.expected_size.is_some_and(|expected_size| {
                self.byte_ranges
                    .last()
                    .is_some_and(|last| last.end as u64 >= expected_size)
            })
    }
}

pub type AvailableRangesChangeObserver = Box<dyn Fn() + Send + Sync>;

pub trait MediaStream: Send + Sync {
    fn create_cursor(&self) -> Box<dyn MediaStreamCursor>;

    // Capture ranges (in ascending order), size, and closure together under the stream's lock.
    fn availability(&self) -> Availability;
    fn available_byte_ranges(&self) -> Vec<ByteRange> {
        self.availability().byte_ranges
    }

    fn expected_size(&self) -> Option<u64>;
    fn is_closed(&self) -> bool;

    // Notify whenever any part of Availability changes. The observer is invoked under the stream's lock,
    // so it must be cheap and must not call back into the stream.
    fn set_available_ranges_change_observer(&self, _observer: Option<AvailableRangesChangeObserver>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn availability(byte_ranges: &[(usize, usize)], expected_size: Option<u64>, is_closed: bool) -> Availability {
        Availability {
            byte_ranges: byte_ranges
                .iter()
                .map(|&(start, end)| ByteRange { start, end })
                .collect(),
            expected_size,
            is_closed,
        }
    }

    #[test]
    fn all_bytes_are_available_once_the_ranges_cover_the_expected_size() {
        assert!(!availability(&[(0, 10)], None, true).all_bytes_are_available());
        assert!(availability(&[(0, 10)], Some(10), false).all_bytes_are_available());
        assert!(!availability(&[(0, 9)], Some(10), false).all_bytes_are_available());
        assert!(!availability(&[(1, 10)], Some(10), false).all_bytes_are_available());
        assert!(!availability(&[(0, 4), (5, 10)], Some(10), false).all_bytes_are_available());
        assert!(availability(&[(0, 5), (5, 10)], Some(10), false).all_bytes_are_available());
        assert!(availability(&[], Some(0), false).all_bytes_are_available());
    }

    #[test]
    fn closing_bytes_are_available_once_a_closed_stream_has_its_last_bytes() {
        assert!(availability(&[(5, 10)], Some(10), true).closing_bytes_are_available());
        assert!(!availability(&[(5, 10)], Some(10), false).closing_bytes_are_available());
        assert!(!availability(&[(5, 9)], Some(10), true).closing_bytes_are_available());
        assert!(!availability(&[], Some(0), true).closing_bytes_are_available());
        assert!(!availability(&[(5, 10)], None, true).closing_bytes_are_available());
    }
}
