/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcompositing_rust::ipc_types::Compositing_VideoFramePlanes as VideoFramePlanes;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::ReadBackVideoPlanesResponse;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, SharedMemoryMapping};
use libmedia_rust::gfx::AlphaType;
use libmedia_rust::video_frame::{VideoFrame, VideoFramePixels};
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use libmedia_rust::video_frame_pool::create_received_video_frame;
use std::sync::Arc;

pub(super) fn receive(planes: VideoFramePlanes) -> Option<Arc<VideoFrame>> {
    let layout = planes.layout()?;
    let source = planes.pixels.map_read_only().ok()?;
    let buffer = AnonymousBuffer::create(layout.total_byte_count).ok()?;
    let mapping = buffer.map_read_write().ok()?;
    // SAFETY: The mapping is this function's own, and nothing else has the buffer yet.
    let bytes = unsafe { ak::slice_from_raw_parts_mut(mapping.as_mut_ptr(), mapping.len()) };
    let mut offset = 0;
    for (start, size) in [
        (0, layout.y_size),
        (layout.u_offset, layout.u_size),
        (layout.v_offset, layout.v_size),
        (layout.alpha_offset, layout.alpha_size),
    ] {
        let plane = bytes.get_mut(start..start.checked_add(size)?)?;
        source.copy_to(offset, plane).ok()?;
        offset += size;
        if planes.metadata.bit_depth > 8 {
            let mask = (1u16 << planes.metadata.bit_depth) - 1;
            for sample in plane.as_chunks_mut::<2>().0 {
                *sample = (u16::from_le_bytes(*sample) & mask).to_le_bytes();
            }
        }
    }
    if offset != source.len() {
        return None;
    }
    create_received_video_frame(&planes.metadata, VideoFramePixels::SharedMemory(buffer), None, 0, None).ok()
}

pub(super) fn read_back(frame: Option<&VideoFrame>) -> ReadBackVideoPlanesResponse {
    let Some(frame) = frame else {
        return ReadBackVideoPlanesResponse {
            success: false,
            planes: None,
        };
    };
    let mut metadata = VideoFrameMetadata::for_frame(frame);
    // FIXME: Keep the planes and color metadata of hardware-decoded video surfaces too.
    if frame.surface().is_some()
        || (!metadata.subsampling.x() && metadata.subsampling.y())
        || frame.alpha_type() == Some(AlphaType::Premultiplied)
        || frame
            .attached_alpha()
            .is_some_and(|alpha| alpha.bit_depth != frame.bit_depth() || alpha.storage.surface().is_some())
    {
        return ReadBackVideoPlanesResponse {
            success: true,
            planes: None,
        };
    }

    metadata.attached_alpha_bit_depth = None;
    let planes = copy_planes(frame).map(|pixels| VideoFramePlanes { metadata, pixels });
    ReadBackVideoPlanesResponse {
        success: planes.is_some(),
        planes,
    }
}

fn copy_planes(frame: &VideoFrame) -> Option<AnonymousBuffer> {
    let layout = frame.plane_layout_in_buffer().ok()?;
    let pixels = frame.storage().pixel_mapping()?;
    let alpha = if let Some(alpha) = frame.attached_alpha() {
        (alpha.storage.pixel_mapping()?, 0, layout.y_size)
    } else {
        (pixels, layout.alpha_offset, layout.alpha_size)
    };
    pack_planes(&[
        (pixels, 0, layout.y_size),
        (pixels, layout.u_offset, layout.u_size),
        (pixels, layout.v_offset, layout.v_size),
        alpha,
    ])
}

fn pack_planes(planes: &[(&SharedMemoryMapping, usize, usize)]) -> Option<AnonymousBuffer> {
    let mut size = 0usize;
    for &(source, offset, length) in planes {
        if offset.checked_add(length)? > source.len() {
            return None;
        }
        size = size.checked_add(length)?;
    }
    let buffer = AnonymousBuffer::create(size).ok()?;
    let mapping = buffer.map_read_write().ok()?;
    if mapping.len() != size || size == 0 {
        return None;
    }
    // SAFETY: The mapping has this size and is this function's own, and nothing else has the buffer yet.
    let mut destination = unsafe { ak::slice_from_raw_parts_mut(mapping.as_mut_ptr(), size) };
    for &(source, offset, length) in planes {
        let (plane, rest) = destination.split_at_mut_checked(length)?;
        source.copy_to(offset, plane).ok()?;
        destination = rest;
    }
    Some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use libmedia_rust::gfx::IntSize;
    use libmedia_rust::subsampling::Subsampling;

    #[test]
    fn reject_invalid_copies() {
        use libmedia_rust::color::coding_independent_code_points::MatrixCoefficients;
        let metadata = VideoFrameMetadata {
            size: IntSize::new(3, 3),
            bit_depth: 8,
            subsampling: Subsampling::yuv420(),
            ..Default::default()
        };
        let copy = |metadata, size| {
            receive(VideoFramePlanes {
                metadata,
                pixels: AnonymousBuffer::create(size).unwrap(),
            })
        };
        assert!(copy(metadata, 17).is_some());
        assert!(copy(metadata, 16).is_none());
        assert!(copy(metadata, 18).is_none());
        assert!(
            copy(
                VideoFrameMetadata {
                    bit_depth: 9,
                    ..metadata
                },
                34
            )
            .is_none()
        );
        assert!(
            copy(
                VideoFrameMetadata {
                    size: IntSize::new(i32::MAX, 1),
                    ..metadata
                },
                17
            )
            .is_none()
        );
        assert!(
            copy(
                VideoFrameMetadata {
                    subsampling: Subsampling::new(false, true),
                    ..metadata
                },
                21
            )
            .is_none()
        );
        let mut invalid = metadata;
        invalid
            .color_metadata
            .cicp
            .set_matrix_coefficients(MatrixCoefficients::Reserved);
        assert!(copy(invalid, 17).is_none());
        invalid
            .color_metadata
            .cicp
            .set_matrix_coefficients(MatrixCoefficients::Identity);
        assert!(copy(invalid, 17).is_none());
    }

    #[test]
    fn invalid_reads_return_no_pixels() {
        let response = read_back(None);
        assert!(!response.success);
        assert!(response.planes.is_none());
        let pixels = AnonymousBuffer::create(8).unwrap().map_read_only().unwrap();
        assert!(pack_planes(&[(&pixels, 0, 8), (&pixels, 7, 2)]).is_none());
        assert!(pack_planes(&[(&pixels, usize::MAX, 2)]).is_none());
        assert!(pack_planes(&[(&pixels, 0, 0)]).is_none());
    }

    #[test]
    fn padded_ten_bit_planes_with_attached_alpha() {
        let metadata = VideoFrameMetadata {
            size: IntSize::new(3, 3),
            bit_depth: 10,
            subsampling: Subsampling::yuv420(),
            alpha_type: Some(AlphaType::Unpremultiplied),
            attached_alpha_bit_depth: Some(10),
            ..Default::default()
        };
        let mut bytes = [255; 136];
        bytes[..18].fill(1);
        bytes[64..72].fill(2);
        bytes[128..].fill(3);
        let pixels = |bytes| VideoFramePixels::SharedMemory(AnonymousBuffer::create_with_bytes(bytes).unwrap());
        let frame = create_received_video_frame(&metadata, pixels(&bytes), Some(pixels(&[0; 18])), 1, None).unwrap();
        let response = read_back(Some(&frame));
        assert!(response.success);
        let planes = response.planes.unwrap();
        assert!(planes.metadata.alpha_type.is_some());
        assert_eq!(planes.metadata.bit_depth, 10);
        let restored = receive(planes).unwrap();
        let bytes = copy_planes(&restored).unwrap().map_read_only().unwrap().to_vec();
        assert_eq!(bytes, [vec![1; 18], vec![2; 8], vec![3; 8], vec![0; 18]].concat());
    }
}
