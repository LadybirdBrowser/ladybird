/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{ByteString, Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::fmt;
use std::panic::Location;

pub type DecoderErrorOr<T> = Result<T, DecoderError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DecoderErrorCategory {
    Aborted,
    PermanentlyUnavailable,
    Unknown,
    IO,
    NeedsMoreInput,
    TryAgain,
    EndOfStream,
    Memory,
    // The input is corrupted.
    Corrupted,
    // Invalid call.
    Invalid,
    // The input uses features that are not yet implemented.
    NotImplemented,
    // A reader doesn't recognize the provided data.
    UnrecognizedFormat,
    // The decoder lost its state, so coded data must be submitted to it again starting from a keyframe.
    NeedsResubmission,
}

pub const fn is_stream_control_flow(category: DecoderErrorCategory) -> bool {
    if matches!(category, DecoderErrorCategory::Aborted) {
        return true;
    }
    if matches!(category, DecoderErrorCategory::PermanentlyUnavailable) {
        return true;
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderError {
    category: DecoderErrorCategory,
    description: String,
}

impl DecoderError {
    pub fn with_description(category: DecoderErrorCategory, description: impl Into<String>) -> DecoderError {
        DecoderError::new(category, description.into())
    }

    pub fn format(category: DecoderErrorCategory, arguments: fmt::Arguments<'_>) -> DecoderError {
        DecoderError::with_description(category, fmt::format(arguments))
    }

    #[track_caller]
    pub fn from_source_location(category: DecoderErrorCategory, description: &str) -> DecoderError {
        let location = Location::caller();
        DecoderError::format(
            category,
            format_args!("[{}:{}]: {}", location.file(), location.line(), description),
        )
    }

    #[track_caller]
    pub fn corrupted(description: &str) -> DecoderError {
        DecoderError::from_source_location(DecoderErrorCategory::Corrupted, description)
    }

    #[track_caller]
    pub fn not_implemented() -> DecoderError {
        let location = Location::caller();
        DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("{}:{} is not implemented", location.file(), location.line()),
        )
    }

    pub fn category(&self) -> DecoderErrorCategory {
        self.category
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    // For compatibility with AK::Error
    pub fn string_literal(&self) -> &str {
        self.description()
    }

    fn new(category: DecoderErrorCategory, description: String) -> DecoderError {
        DecoderError { category, description }
    }
}

pub const fn decoder_error_category_to_string(category: DecoderErrorCategory) -> &'static str {
    match category {
        DecoderErrorCategory::Aborted => "Aborted",
        DecoderErrorCategory::PermanentlyUnavailable => "PermanentlyUnavailable",
        DecoderErrorCategory::Unknown => "Unknown",
        DecoderErrorCategory::IO => "IO",
        DecoderErrorCategory::NeedsMoreInput => "NeedsMoreInput",
        DecoderErrorCategory::TryAgain => "TryAgain",
        DecoderErrorCategory::EndOfStream => "EndOfStream",
        DecoderErrorCategory::Memory => "Memory",
        DecoderErrorCategory::Corrupted => "Corrupted",
        DecoderErrorCategory::Invalid => "Invalid",
        DecoderErrorCategory::NotImplemented => "NotImplemented",
        DecoderErrorCategory::UnrecognizedFormat => "UnrecognizedFormat",
        DecoderErrorCategory::NeedsResubmission => "NeedsResubmission",
    }
}

#[macro_export]
macro_rules! decoder_try {
    ($category:expr, $expression:expr) => {
        match $expression {
            Ok(value) => value,
            Err(error) => {
                return Err($crate::decoder_error::DecoderError::from_source_location(
                    $category,
                    &error.to_string(),
                ));
            }
        }
    };
}

#[macro_export]
macro_rules! decoder_try_alloc {
    ($expression:expr) => {
        $crate::decoder_try!($crate::decoder_error::DecoderErrorCategory::Memory, $expression)
    };
}

#[track_caller]
pub fn try_copy_bytes(bytes: &[u8]) -> DecoderErrorOr<Box<[u8]>> {
    let mut copy = Vec::new();
    decoder_try_alloc!(copy.try_reserve_exact(bytes.len()));
    copy.extend_from_slice(bytes);
    Ok(copy.into_boxed_slice())
}

#[track_caller]
pub fn try_zeroed_bytes(size: usize) -> DecoderErrorOr<Box<[u8]>> {
    let mut bytes = Vec::new();
    decoder_try_alloc!(bytes.try_reserve_exact(size));
    bytes.resize(size, 0);
    Ok(bytes.into_boxed_slice())
}

impl fmt::Display for DecoderErrorCategory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(decoder_error_category_to_string(*self))
    }
}

impl fmt::Display for DecoderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "[DecoderError] ({}): {}",
            self.category(),
            self.description()
        )
    }
}

impl std::error::Error for DecoderError {}

impl Encode for DecoderError {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&(self.category() as u8))?;
        encoder.encode(self.description().as_bytes())?;
        Ok(())
    }
}

impl Decode for DecoderError {
    const MIN_ENCODED_SIZE: usize = size_of::<u8>() + ByteString::MIN_ENCODED_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let category = decoder.decode::<u8>()?;
        if category > DecoderErrorCategory::UnrecognizedFormat as u8 {
            return Err(DecodeError::InvalidValue("IPC: Invalid decoder error category"));
        }
        let category = match category {
            0 => DecoderErrorCategory::Aborted,
            1 => DecoderErrorCategory::PermanentlyUnavailable,
            2 => DecoderErrorCategory::Unknown,
            3 => DecoderErrorCategory::IO,
            4 => DecoderErrorCategory::NeedsMoreInput,
            5 => DecoderErrorCategory::TryAgain,
            6 => DecoderErrorCategory::EndOfStream,
            7 => DecoderErrorCategory::Memory,
            8 => DecoderErrorCategory::Corrupted,
            9 => DecoderErrorCategory::Invalid,
            10 => DecoderErrorCategory::NotImplemented,
            11 => DecoderErrorCategory::UnrecognizedFormat,
            _ => unreachable!(),
        };
        let description = decoder.decode::<ByteString>()?;
        Ok(DecoderError::with_description(
            category,
            String::from_utf8_lossy(&description.0).into_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_formatted_with_their_category() {
        let error = DecoderError::with_description(DecoderErrorCategory::Corrupted, "bad data");
        assert_eq!(error.to_string(), "[DecoderError] (Corrupted): bad data");
        assert_eq!(format!("{:>12}", DecoderErrorCategory::IO), "IO");
        assert_eq!(
            DecoderError::format(DecoderErrorCategory::IO, format_args!("{} bytes", 3)).description(),
            "3 bytes"
        );
    }

    #[test]
    fn source_locations_name_the_caller() {
        let line = line!() + 1;
        let error = DecoderError::corrupted("bad data");
        assert_eq!(error.category(), DecoderErrorCategory::Corrupted);
        assert_eq!(error.description(), format!("[{}:{line}]: bad data", file!()));

        let line = line!() + 1;
        let error = DecoderError::not_implemented();
        assert_eq!(error.category(), DecoderErrorCategory::NotImplemented);
        assert_eq!(error.description(), format!("{}:{line} is not implemented", file!()));
    }

    fn fail_allocation() -> DecoderErrorOr<()> {
        let mut vector = Vec::<u8>::new();
        decoder_try_alloc!(vector.try_reserve(usize::MAX));
        Ok(())
    }

    fn parse_number(text: &str) -> DecoderErrorOr<u32> {
        Ok(decoder_try!(DecoderErrorCategory::Corrupted, text.parse::<u32>()))
    }

    #[test]
    fn tried_errors_become_decoder_errors_at_the_site_of_the_try() {
        let error = fail_allocation().unwrap_err();
        assert_eq!(error.category(), DecoderErrorCategory::Memory);
        assert!(error.description().starts_with(&format!("[{}:", file!())));

        assert_eq!(parse_number("12"), Ok(12));
        let error = parse_number("x").unwrap_err();
        assert_eq!(error.category(), DecoderErrorCategory::Corrupted);
        assert!(error.description().starts_with(&format!("[{}:", file!())));
        assert!(error.description().ends_with("]: invalid digit found in string"));
    }

    #[test]
    fn stream_control_flow_categories() {
        assert!(is_stream_control_flow(DecoderErrorCategory::Aborted));
        assert!(is_stream_control_flow(DecoderErrorCategory::PermanentlyUnavailable));
        assert!(!is_stream_control_flow(DecoderErrorCategory::EndOfStream));
    }

    #[test]
    fn errors_go_as_their_category_and_description() {
        let error = DecoderError::with_description(DecoderErrorCategory::EndOfStream, "done");
        let mut encoder = Encoder::new();
        encoder.encode(&error).unwrap();
        let (bytes, _) = encoder.finish();

        let mut expected = vec![6u8];
        expected.extend_from_slice(&4u32.to_ne_bytes());
        expected.extend_from_slice(b"done");
        assert_eq!(bytes, expected);
        assert_eq!(Decoder::new(&expected, []).decode::<DecoderError>(), Ok(error));
    }

    #[test]
    fn descriptions_that_are_not_utf8_arrive_lossily() {
        let mut bytes = vec![8u8];
        bytes.extend_from_slice(&2u32.to_ne_bytes());
        bytes.extend_from_slice(&[b'a', 0xff]);
        assert_eq!(
            Decoder::new(&bytes, []).decode::<DecoderError>(),
            Ok(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "a\u{fffd}"
            ))
        );
    }

    #[test]
    fn categories_past_unrecognized_format_are_refused() {
        for category in [11u8, 12, 13, 0xff] {
            let mut bytes = vec![category];
            bytes.extend_from_slice(&0u32.to_ne_bytes());
            let result = Decoder::new(&bytes, []).decode::<DecoderError>();
            if category == 11 {
                assert_eq!(
                    result,
                    Ok(DecoderError::with_description(
                        DecoderErrorCategory::UnrecognizedFormat,
                        ""
                    ))
                );
            } else {
                assert_eq!(
                    result,
                    Err(DecodeError::InvalidValue("IPC: Invalid decoder error category"))
                );
            }
        }
    }

    #[test]
    fn a_truncated_description_is_refused() {
        let mut bytes = vec![0u8];
        bytes.extend_from_slice(&4u32.to_ne_bytes());
        bytes.extend_from_slice(b"ab");
        assert!(Decoder::new(&bytes, []).decode::<DecoderError>().is_err());
    }
}
