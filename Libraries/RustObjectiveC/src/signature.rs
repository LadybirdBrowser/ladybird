/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The arguments of the blocks and methods made here, and their encodings.
//!
//! An encoding is made from the Rust types of the arguments when this is compiled, with each argument's offset in the
//! argument frame as the compiler counts it: pointer-sized for the block itself, or for the receiver and the selector
//! of a method, and at least the size of an `int` for an integer.

use crate::encoding::Encode;
use std::ffi::CStr;

mod sealed {
    pub trait Sealed {}
}

/// The arguments of a block or a method, named by the type of a Rust function that takes them, as
/// `fn(RawId, usize, *mut Bool)`. Blocks and methods made here return nothing.
pub trait Signature: sealed::Sealed + 'static {
    /// The encoding of a block that takes the arguments.
    #[doc(hidden)]
    const BLOCK_ENCODING: &'static EncodingBuffer;
    /// The encoding of a method that takes the arguments.
    #[doc(hidden)]
    const METHOD_ENCODING: &'static EncodingBuffer;
}

const POINTER_SIZE: usize = size_of::<*const ()>();

/// The bytes that an argument takes in the argument frame, which is at least those of an `int` for an integer.
const fn frame_size_of<T>() -> usize {
    let size = size_of::<T>();
    if size < size_of::<i32>() {
        size_of::<i32>()
    } else {
        size
    }
}

macro_rules! signature {
    ($($type:ident),*) => {
        impl<$($type: Encode),*> sealed::Sealed for fn($($type),*) {}

        impl<$($type: Encode),*> Signature for fn($($type),*) {
            const BLOCK_ENCODING: &'static EncodingBuffer = &EncodingBuffer::of_function(&[
                ("@?", POINTER_SIZE),
                $((<$type as Encode>::ENCODING, frame_size_of::<$type>())),*
            ]);
            const METHOD_ENCODING: &'static EncodingBuffer = &EncodingBuffer::of_function(&[
                ("@", POINTER_SIZE),
                (":", POINTER_SIZE),
                $((<$type as Encode>::ENCODING, frame_size_of::<$type>())),*
            ]);
        }
    };
}

signature!();
signature!(A);
signature!(A, B);
signature!(A, B, C);
signature!(A, B, C, D);
signature!(A, B, C, D, E);
signature!(A, B, C, D, E, F);

const ENCODING_CAPACITY: usize = 192;

/// An encoding made when this is compiled, which ends in a nul.
#[doc(hidden)]
pub struct EncodingBuffer {
    bytes: [u8; ENCODING_CAPACITY],
    length: usize,
}

impl EncodingBuffer {
    /// The encoding of a function that returns nothing, and takes the arguments, the implicit ones first, each given
    /// with its encoding and the bytes it takes in the argument frame.
    const fn of_function(arguments: &[(&str, usize)]) -> Self {
        let mut frame_size = 0;
        let mut index = 0;
        while index < arguments.len() {
            frame_size += arguments[index].1;
            index += 1;
        }

        let mut encoding = Self {
            bytes: [0; ENCODING_CAPACITY],
            length: 0,
        };
        encoding.push(<() as Encode>::ENCODING.as_bytes());
        encoding.push_number(frame_size);
        let mut offset = 0;
        index = 0;
        while index < arguments.len() {
            encoding.push(arguments[index].0.as_bytes());
            encoding.push_number(offset);
            offset += arguments[index].1;
            index += 1;
        }
        encoding
    }

    const fn push(&mut self, text: &[u8]) {
        let mut index = 0;
        while index < text.len() {
            self.push_byte(text[index]);
            index += 1;
        }
    }

    const fn push_number(&mut self, number: usize) {
        let mut digits = [0u8; 20];
        let mut count = 0;
        let mut rest = number;
        loop {
            digits[count] = b'0' + (rest % 10) as u8;
            count += 1;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        while count > 0 {
            count -= 1;
            self.push_byte(digits[count]);
        }
    }

    const fn push_byte(&mut self, byte: u8) {
        assert!(
            self.length + 1 < ENCODING_CAPACITY,
            "an encoding and its nul fit the buffer"
        );
        self.bytes[self.length] = byte;
        self.length += 1;
    }

    pub(crate) const fn as_c_str(&'static self) -> &'static CStr {
        match CStr::from_bytes_until_nul(&self.bytes) {
            Ok(encoding) => encoding,
            Err(_) => panic!("an encoding ends in a nul"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::Bool;
    use crate::runtime::RawId;

    #[test]
    fn block_encoding_counts_the_block_and_each_argument() {
        assert_eq!(<fn()>::BLOCK_ENCODING.as_c_str(), c"v8@?0");
        assert_eq!(<fn(RawId)>::BLOCK_ENCODING.as_c_str(), c"v16@?0@8");
        assert_eq!(<fn(RawId, RawId)>::BLOCK_ENCODING.as_c_str(), c"v24@?0@8@16");
        assert_eq!(
            <fn(RawId, usize, *mut Bool)>::BLOCK_ENCODING.as_c_str(),
            c"v32@?0@8Q16^v24"
        );
    }

    #[test]
    fn method_encoding_counts_the_receiver_the_selector_and_each_argument() {
        assert_eq!(<fn()>::METHOD_ENCODING.as_c_str(), c"v16@0:8");
        assert_eq!(<fn(RawId, u32, isize)>::METHOD_ENCODING.as_c_str(), c"v36@0:8@16I24q28");
        let bool_encoding = if cfg!(target_arch = "x86_64") {
            c"v28@0:8@16c24"
        } else {
            c"v28@0:8@16B24"
        };
        assert_eq!(<fn(RawId, Bool)>::METHOD_ENCODING.as_c_str(), bool_encoding);
    }
}
