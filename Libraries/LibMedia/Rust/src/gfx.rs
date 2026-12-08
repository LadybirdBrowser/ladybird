/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libipc_rust::wire::{Decode, Encode};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
pub struct Size<T> {
    width: T,
    height: T,
}

pub type IntSize = Size<i32>;

impl<T: Copy> Size<T> {
    pub const fn new(width: T, height: T) -> Self {
        Self { width, height }
    }

    pub const fn width(&self) -> T {
        self.width
    }

    pub const fn height(&self) -> T {
        self.height
    }

    pub fn set_width(&mut self, width: T) {
        self.width = width;
    }

    pub fn set_height(&mut self, height: T) {
        self.height = height;
    }
}

impl Size<i32> {
    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub const fn to_type(self) -> Size<u32> {
        Size::new(self.width as u32, self.height as u32)
    }
}

impl Size<u32> {
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub const fn to_type(self) -> Size<i32> {
        Size::new(self.width as i32, self.height as i32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum AlphaType {
    Premultiplied,
    Unpremultiplied,
}

#[cfg(test)]
mod tests {
    use super::*;
    use libipc_rust::wire::{Decoder, Encoder};

    #[test]
    fn sizes_go_as_width_and_height() {
        let mut encoder = Encoder::new();
        encoder.encode(&IntSize::new(-2, 7)).unwrap();
        encoder.encode(&Size::<u32>::new(3, 4)).unwrap();
        let (bytes, _) = encoder.finish();
        let mut expected = Vec::new();
        expected.extend_from_slice(&(-2i32).to_ne_bytes());
        expected.extend_from_slice(&7i32.to_ne_bytes());
        expected.extend_from_slice(&3u32.to_ne_bytes());
        expected.extend_from_slice(&4u32.to_ne_bytes());
        assert_eq!(bytes, expected);

        let mut decoder = Decoder::new(&bytes, []);
        assert_eq!(decoder.decode::<IntSize>().unwrap(), IntSize::new(-2, 7));
        assert_eq!(decoder.decode::<Size<u32>>().unwrap(), Size::new(3, 4));
    }

    #[test]
    fn alpha_types_go_as_their_byte() {
        let mut encoder = Encoder::new();
        encoder.encode(&AlphaType::Premultiplied).unwrap();
        encoder.encode(&AlphaType::Unpremultiplied).unwrap();
        assert_eq!(encoder.finish().0, [0, 1]);
        assert!(Decoder::new(&[2], []).decode::<AlphaType>().is_err());
    }
}
