/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::Size;
use crate::limits::video_frame_exceeds_limits;
use crate::picture_feed::i420_planes::tight_i420_layout;

pub use crate::ipc_types::Media_PictureColor as PictureColor;
pub use crate::ipc_types::Media_PictureLayout as PictureLayout;

const BYTES_PER_BGRA_PIXEL: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureFormat {
    pub layout: PictureLayout,
    pub color: PictureColor,
}

impl PictureFormat {
    pub const CAMERA_I420: Self = Self {
        layout: PictureLayout::I420,
        color: PictureColor::Unspecified,
    };
    pub const SRGB_I420: Self = Self {
        layout: PictureLayout::I420,
        color: PictureColor::Srgb,
    };
    pub const SRGB_BGRA: Self = Self {
        layout: PictureLayout::Bgra,
        color: PictureColor::Srgb,
    };
}

impl PictureLayout {
    pub fn pitch(self, size: Size<u32>) -> u32 {
        match self {
            Self::I420 => 0,
            Self::Bgra => size.width().saturating_mul(BYTES_PER_BGRA_PIXEL),
        }
    }

    // None for a size that no frame can have.
    pub fn byte_count(self, size: Size<u32>) -> Option<usize> {
        match self {
            Self::I420 => Some(tight_i420_layout(size)?.byte_count),
            Self::Bgra => {
                if !is_size_of_a_frame(size) {
                    return None;
                }
                let pitch = usize::try_from(self.pitch(size)).ok()?;
                pitch.checked_mul(usize::try_from(size.height()).ok()?)
            }
        }
    }
}

pub(super) fn is_size_of_a_frame(size: Size<u32>) -> bool {
    !size.is_empty() && !video_frame_exceeds_limits(u64::from(size.width()), u64::from(size.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_say_how_large_their_pictures_are() {
        let size = Size::new(3, 1);
        assert_eq!(PictureLayout::I420.pitch(size), 0);
        assert_eq!(PictureLayout::I420.byte_count(size), Some(7));
        assert_eq!(PictureLayout::Bgra.pitch(size), 12);
        assert_eq!(PictureLayout::Bgra.byte_count(size), Some(12));
    }

    #[test]
    fn no_layout_has_pictures_of_a_size_that_no_frame_can_have() {
        for layout in [PictureLayout::I420, PictureLayout::Bgra] {
            assert_eq!(layout.byte_count(Size::new(0, 2)), None);
            assert_eq!(layout.byte_count(Size::new(40000, 2)), None);
        }
    }
}
