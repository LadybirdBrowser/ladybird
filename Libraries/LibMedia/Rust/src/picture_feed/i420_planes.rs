/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::Size;
use crate::limits::video_frame_exceeds_limits;

// Where the planes of an 8-bit 4:2:0 frame start when they follow one another without gaps: luma, blue, then red.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TightI420Layout {
    pub u_offset: usize,
    pub v_offset: usize,
    pub byte_count: usize,
}

fn chroma_dimension(dimension: usize) -> usize {
    dimension.div_ceil(2)
}

// None for a size that no frame can have. Each plane is as large as frame_plane_layout() says, as readers check, but
// without calling into the C++ that the codecs carry.
pub fn tight_i420_layout(size: Size<u32>) -> Option<TightI420Layout> {
    if size.is_empty() || video_frame_exceeds_limits(u64::from(size.width()), u64::from(size.height())) {
        return None;
    }
    let (width, height) = (
        usize::try_from(size.width()).ok()?,
        usize::try_from(size.height()).ok()?,
    );
    let luma_size = width.checked_mul(height)?;
    let chroma_size = chroma_dimension(width).checked_mul(chroma_dimension(height))?;
    let v_offset = luma_size.checked_add(chroma_size)?;
    Some(TightI420Layout {
        u_offset: luma_size,
        v_offset,
        byte_count: v_offset.checked_add(chroma_size)?,
    })
}

// The planes of a frame of 8-bit 4:2:0 pixels in the tight layout.
pub struct I420Planes<'a> {
    width: usize,
    height: usize,
    y: &'a mut [u8],
    u: &'a mut [u8],
    v: &'a mut [u8],
}

impl<'a> I420Planes<'a> {
    // None for a size that no frame can have, or if the bytes are too few for a frame of the size.
    pub fn new(bytes: &'a mut [u8], size: Size<u32>) -> Option<Self> {
        let layout = tight_i420_layout(size)?;
        let (y_and_u, v) = bytes.get_mut(..layout.byte_count)?.split_at_mut(layout.v_offset);
        let (y, u) = y_and_u.split_at_mut(layout.u_offset);
        Some(Self {
            width: usize::try_from(size.width()).ok()?,
            height: usize::try_from(size.height()).ok()?,
            y,
            u,
            v,
        })
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn chroma_width(&self) -> usize {
        chroma_dimension(self.width)
    }

    pub fn chroma_height(&self) -> usize {
        chroma_dimension(self.height)
    }

    // Luma, blue and red: each as large as the dimensions say, in rows as wide as its plane.
    pub fn planes(&self) -> (&[u8], &[u8], &[u8]) {
        (&*self.y, &*self.u, &*self.v)
    }

    pub fn planes_mut(&mut self) -> (&mut [u8], &mut [u8], &mut [u8]) {
        (&mut *self.y, &mut *self.u, &mut *self.v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planes_follow_one_another_without_gaps() {
        assert_eq!(
            tight_i420_layout(Size::new(4, 2)),
            Some(TightI420Layout {
                u_offset: 8,
                v_offset: 10,
                byte_count: 12,
            })
        );
        // Odd sizes round the chroma up.
        assert_eq!(
            tight_i420_layout(Size::new(3, 1)),
            Some(TightI420Layout {
                u_offset: 3,
                v_offset: 5,
                byte_count: 7,
            })
        );
        assert_eq!(tight_i420_layout(Size::new(0, 2)), None);
        assert_eq!(tight_i420_layout(Size::new(40000, 2)), None);
    }

    #[test]
    fn planes_must_fit_the_bytes() {
        let mut bytes = vec![0u8; 13];
        assert!(I420Planes::new(&mut bytes, Size::new(4, 2)).is_some());
        assert!(I420Planes::new(&mut bytes[..11], Size::new(4, 2)).is_none());
        assert!(I420Planes::new(&mut bytes, Size::new(0, 2)).is_none());
    }

    #[test]
    fn odd_sizes_round_the_chroma_up() {
        let mut bytes = vec![0u8; 7];
        let mut planes = I420Planes::new(&mut bytes, Size::new(3, 1)).unwrap();
        assert_eq!((planes.chroma_width(), planes.chroma_height()), (2, 1));
        let (y, u, v) = planes.planes_mut();
        assert_eq!((y.len(), u.len(), v.len()), (3, 2, 2));
    }
}
