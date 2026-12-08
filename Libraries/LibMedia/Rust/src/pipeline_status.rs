/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::Size;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PipelineStatus {
    Pending,
    HaveData,
    Blocked,
    Suspended,
    EndOfStream,
    Error,
}

pub const fn is_waiting_for_data(status: PipelineStatus) -> bool {
    !matches!(status, PipelineStatus::HaveData)
}

pub const fn is_terminal(status: PipelineStatus) -> bool {
    if matches!(status, PipelineStatus::Error) {
        return true;
    }
    if matches!(status, PipelineStatus::EndOfStream) {
        return true;
    }
    false
}

pub const fn resolves_seek(status: PipelineStatus) -> bool {
    if !is_waiting_for_data(status) {
        return true;
    }
    if is_terminal(status) {
        return true;
    }
    if matches!(status, PipelineStatus::Suspended) {
        return true;
    }
    false
}

pub const fn status_change_should_wake(previous: PipelineStatus, current: PipelineStatus) -> bool {
    if previous as u8 == current as u8 {
        return false;
    }
    if !resolves_seek(current) {
        return false;
    }
    if is_waiting_for_data(previous) {
        return true;
    }
    if matches!(previous, PipelineStatus::EndOfStream) {
        return true;
    }
    false
}

pub const fn select_combined_pipeline_status(a: PipelineStatus, b: PipelineStatus) -> PipelineStatus {
    if matches!(a, PipelineStatus::Error) || matches!(b, PipelineStatus::Error) {
        return PipelineStatus::Error;
    }
    if matches!(a, PipelineStatus::Blocked) || matches!(b, PipelineStatus::Blocked) {
        return PipelineStatus::Blocked;
    }
    if matches!(a, PipelineStatus::Pending) || matches!(b, PipelineStatus::Pending) {
        return PipelineStatus::Pending;
    }
    if matches!(a, PipelineStatus::HaveData) || matches!(b, PipelineStatus::HaveData) {
        return PipelineStatus::HaveData;
    }
    if matches!(a, PipelineStatus::Suspended) || matches!(b, PipelineStatus::Suspended) {
        return PipelineStatus::Suspended;
    }
    PipelineStatus::EndOfStream
}

// A monotonically increasing number representing a point a pipeline's owner wants to observe at its outputs.
pub type PipelineCheckpoint = u64;

pub type PipelineStateChangeHandler = Box<dyn FnMut(PipelineStatus, PipelineCheckpoint) + Send>;
pub type PipelineWakeHandler = Box<dyn FnMut() + Send>;
pub type PipelineResizeHandler = Box<dyn FnMut(Size<u32>) + Send>;

pub const fn pipeline_status_to_string(status: PipelineStatus) -> &'static str {
    match status {
        PipelineStatus::Pending => "Pending",
        PipelineStatus::HaveData => "HaveData",
        PipelineStatus::Blocked => "Blocked",
        PipelineStatus::Suspended => "Suspended",
        PipelineStatus::EndOfStream => "EndOfStream",
        PipelineStatus::Error => "Error",
    }
}

impl fmt::Display for PipelineStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(pipeline_status_to_string(*self))
    }
}

impl Encode for PipelineStatus {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&(*self as u8))
    }
}

impl Decode for PipelineStatus {
    const MIN_ENCODED_SIZE: usize = size_of::<u8>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        // A peer can send any value for the status.
        Ok(match decoder.decode::<u8>()? {
            0 => Self::Pending,
            1 => Self::HaveData,
            2 => Self::Blocked,
            3 => Self::Suspended,
            4 => Self::EndOfStream,
            _ => Self::Error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_go_as_their_byte_and_unknown_ones_arrive_as_errors() {
        let statuses = [
            PipelineStatus::Pending,
            PipelineStatus::HaveData,
            PipelineStatus::Blocked,
            PipelineStatus::Suspended,
            PipelineStatus::EndOfStream,
            PipelineStatus::Error,
        ];
        for (byte, status) in statuses.into_iter().enumerate() {
            let mut encoder = Encoder::new();
            encoder.encode(&status).unwrap();
            assert_eq!(encoder.finish().0, [byte as u8]);
            assert_eq!(Decoder::new(&[byte as u8], []).decode::<PipelineStatus>(), Ok(status));
        }
        for byte in [6, 0xff] {
            assert_eq!(
                Decoder::new(&[byte], []).decode::<PipelineStatus>(),
                Ok(PipelineStatus::Error)
            );
        }
    }
}
