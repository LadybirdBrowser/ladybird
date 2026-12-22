/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::Size;
use crate::limits::video_frame_exceeds_limits;
use crate::picture_feed::i420_planes::tight_i420_layout;

const BYTES_PER_BGRA_PIXEL: u32 = 4;

// The formats of PictureFeedClient.ipc, by their numbers there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PictureFormat {
    CameraI420 = 0,
    PremultipliedSrgbBgra = 1,
    // sRGB converted with the BT.601 matrix in limited range.
    SrgbI420 = 2,
}

impl PictureFormat {
    // From the start of one row to the start of the next, or 0 for planes that follow one another without gaps.
    pub fn pitch(self, size: Size<u32>) -> u32 {
        match self {
            Self::CameraI420 | Self::SrgbI420 => 0,
            Self::PremultipliedSrgbBgra => size.width().saturating_mul(BYTES_PER_BGRA_PIXEL),
        }
    }

    // None for a size that no frame can have.
    pub fn byte_count(self, size: Size<u32>) -> Option<usize> {
        match self {
            Self::CameraI420 | Self::SrgbI420 => Some(tight_i420_layout(size)?.byte_count),
            Self::PremultipliedSrgbBgra => {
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
    fn formats_say_how_their_pictures_are_laid_out() {
        let size = Size::new(3, 1);
        for format in [PictureFormat::CameraI420, PictureFormat::SrgbI420] {
            assert_eq!((format.pitch(size), format.byte_count(size)), (0, Some(7)));
        }
        let bgra = PictureFormat::PremultipliedSrgbBgra;
        assert_eq!((bgra.pitch(size), bgra.byte_count(size)), (12, Some(12)));
    }

    #[test]
    fn no_format_has_pictures_of_a_size_that_no_frame_can_have() {
        for format in [
            PictureFormat::CameraI420,
            PictureFormat::PremultipliedSrgbBgra,
            PictureFormat::SrgbI420,
        ] {
            assert_eq!(format.byte_count(Size::new(0, 2)), None);
            assert_eq!(format.byte_count(Size::new(40000, 2)), None);
        }
    }
}
