/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::bindings::environment_settings_object::current_settings_object;
use crate::canvas_2d::canvas::create_transport_for_settings_object;
use crate::canvas_2d::host::{CompositorTransport, VideoFrameRegistration};
use VideoPixelFormat::*;
use libcompositing_rust::ipc_types::Compositing_VideoFramePlanes as VideoFramePlanes;
use libcompositing_rust::video_frame_hold::VideoFrameHold;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libjs_rust::api::Vm;
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::gfx::{AlphaType, IntSize};
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_frame_metadata::VideoFrameMetadata as MediaMetadata;

pub(super) struct Planar {
    pub color: ColorMetadata,
    registration: Rc<VideoFrameRegistration>,
}

impl Planar {
    pub fn new(color: ColorMetadata) -> Rc<Self> {
        Rc::new(Self {
            color,
            registration: Rc::default(),
        })
    }

    pub fn from_color(color: VideoColorSpaceInit) -> Rc<Self> {
        let primaries = match color.primaries {
            Some(VideoColorPrimaries::Bt709) => ColorPrimaries::BT709,
            Some(VideoColorPrimaries::Bt470bg) => ColorPrimaries::BT470BG,
            Some(VideoColorPrimaries::Smpte170m) => ColorPrimaries::BT601,
            Some(VideoColorPrimaries::Bt2020) => ColorPrimaries::BT2020,
            Some(VideoColorPrimaries::Smpte432) => ColorPrimaries::SMPTE432,
            None => ColorPrimaries::Unspecified,
        };
        let transfer = match color.transfer {
            Some(VideoTransferCharacteristics::Bt709) => TransferCharacteristics::BT709,
            Some(VideoTransferCharacteristics::Smpte170m) => TransferCharacteristics::BT601,
            Some(VideoTransferCharacteristics::Iec6196621) => TransferCharacteristics::SRGB,
            Some(VideoTransferCharacteristics::Linear) => TransferCharacteristics::Linear,
            Some(VideoTransferCharacteristics::Pq) => TransferCharacteristics::SMPTE2084,
            Some(VideoTransferCharacteristics::Hlg) => TransferCharacteristics::HLG,
            None => TransferCharacteristics::Unspecified,
        };
        let matrix = match color.matrix {
            Some(VideoMatrixCoefficients::Rgb) => MatrixCoefficients::Identity,
            Some(VideoMatrixCoefficients::Bt709) => MatrixCoefficients::BT709,
            Some(VideoMatrixCoefficients::Bt470bg) => MatrixCoefficients::BT470BG,
            Some(VideoMatrixCoefficients::Smpte170m) => MatrixCoefficients::BT601,
            Some(VideoMatrixCoefficients::Bt2020Ncl) => MatrixCoefficients::BT2020NonConstantLuminance,
            None => MatrixCoefficients::Unspecified,
        };
        let range = match color.full_range {
            Some(true) => VideoFullRangeFlag::Full,
            Some(false) => VideoFullRangeFlag::Studio,
            None => VideoFullRangeFlag::Unspecified,
        };
        Self::new(ColorMetadata {
            cicp: CodingIndependentCodePoints::new(primaries, transfer, matrix, range),
            ..Default::default()
        })
    }
}

fn color_space(cicp: CodingIndependentCodePoints) -> VideoColorSpaceInit {
    VideoColorSpaceInit {
        primaries: match cicp.color_primaries() {
            ColorPrimaries::BT709 => Some(VideoColorPrimaries::Bt709),
            ColorPrimaries::BT470BG => Some(VideoColorPrimaries::Bt470bg),
            ColorPrimaries::BT601 => Some(VideoColorPrimaries::Smpte170m),
            ColorPrimaries::BT2020 => Some(VideoColorPrimaries::Bt2020),
            ColorPrimaries::SMPTE432 => Some(VideoColorPrimaries::Smpte432),
            _ => None,
        },
        transfer: match cicp.transfer_characteristics() {
            TransferCharacteristics::BT709 => Some(VideoTransferCharacteristics::Bt709),
            TransferCharacteristics::BT601 => Some(VideoTransferCharacteristics::Smpte170m),
            TransferCharacteristics::SRGB => Some(VideoTransferCharacteristics::Iec6196621),
            TransferCharacteristics::Linear => Some(VideoTransferCharacteristics::Linear),
            TransferCharacteristics::SMPTE2084 => Some(VideoTransferCharacteristics::Pq),
            TransferCharacteristics::HLG => Some(VideoTransferCharacteristics::Hlg),
            _ => None,
        },
        matrix: match cicp.matrix_coefficients() {
            MatrixCoefficients::Identity => Some(VideoMatrixCoefficients::Rgb),
            MatrixCoefficients::BT709 => Some(VideoMatrixCoefficients::Bt709),
            MatrixCoefficients::BT470BG => Some(VideoMatrixCoefficients::Bt470bg),
            MatrixCoefficients::BT601 => Some(VideoMatrixCoefficients::Smpte170m),
            MatrixCoefficients::BT2020NonConstantLuminance => Some(VideoMatrixCoefficients::Bt2020Ncl),
            _ => None,
        },
        full_range: match cicp.video_full_range_flag() {
            VideoFullRangeFlag::Full => Some(true),
            VideoFullRangeFlag::Studio => Some(false),
            _ => None,
        },
    }
}

impl Picture {
    pub(super) fn from_video_planes(planes: VideoFramePlanes, display: (i32, i32)) -> WebIdlResult<Self> {
        planes.layout().ok_or_else(invalid)?;
        let m = planes.metadata;
        let formats = match (m.subsampling.x(), m.subsampling.y(), m.alpha_type.is_some()) {
            (true, true, false) => [I420, I420P10, I420P12],
            (true, true, true) => [I420A, I420AP10, I420AP12],
            (true, false, false) => [I422, I422P10, I422P12],
            (true, false, true) => [I422A, I422AP10, I422AP12],
            (false, false, false) => [I444, I444P10, I444P12],
            (false, false, true) => [I444A, I444AP10, I444AP12],
            _ => return Err(invalid()),
        };
        let format = match m.bit_depth {
            8 => formats[0],
            10 => formats[1],
            12 => formats[2],
            _ => return Err(invalid()),
        };
        let coded = Rect::full(m.size.width() as u32, m.size.height() as u32)?;
        let display = Rect::full(display.0 as u32, display.1 as u32)?;
        let mapping = planes.pixels.map_read_only().map_err(|_| unavailable())?;
        if mapping.len() != Layout::new(coded, format, None)?.size as usize {
            return Err(invalid());
        }
        let bytes = mapping.try_to_vec().map_err(|_| unavailable())?;
        Ok(Self {
            buffer: Rc::new(pixels::FrameBytes::Owned(bytes)),
            format,
            coded,
            visible: coded,
            display: (display.w, display.h),
            turns: 0,
            flip: false,
            color: color_space(m.color_metadata.cicp),
            planar: Some(Planar::new(m.color_metadata)),
            metadata: VideoFrameMetadata::default(),
        })
    }

    fn video_planes(&self, mut color_metadata: ColorMetadata) -> Option<VideoFramePlanes> {
        let (sx, sy) = self.format.subsampling();
        // A page can give any format the identity matrix, but only planes of the same size can use it.
        let cicp = &mut color_metadata.cicp;
        if (sx, sy) != (1, 1) && cicp.matrix_coefficients() == MatrixCoefficients::Identity {
            cicp.set_matrix_coefficients(MatrixCoefficients::Unspecified);
        }
        let metadata = MediaMetadata {
            size: IntSize::new(self.coded.w as i32, self.coded.h as i32),
            subsampling: Subsampling::new(sx == 2, sy == 2),
            bit_depth: self.format.depth() as u8,
            alpha_type: (self.format != self.format.opaque()).then_some(AlphaType::Unpremultiplied),
            color_metadata,
            ..Default::default()
        };
        // The Compositor closes the connection over metadata that isn't valid.
        if !metadata.is_valid() {
            return None;
        }
        let bytes = self.buffer.as_slice();
        let pixels = if self.format == NV12 {
            let (y, uv) = bytes.split_at((self.coded.w * self.coded.h) as usize);
            let mut split = Vec::new();
            split.try_reserve_exact(bytes.len()).ok()?;
            split.extend_from_slice(y);
            split.extend(uv.iter().step_by(2));
            split.extend(uv.iter().skip(1).step_by(2));
            AnonymousBuffer::create_with_bytes(&split)
        } else {
            AnonymousBuffer::create_with_bytes(bytes)
        }
        .ok()?;
        Some(VideoFramePlanes { metadata, pixels })
    }

    pub(super) fn transport() -> Option<CompositorTransport> {
        let settings = current_settings_object(Vm::of_this_thread());
        create_transport_for_settings_object(&settings)
    }

    pub(super) fn hold(&self) -> Option<Rc<VideoFrameHold>> {
        self.planar.as_ref()?;
        self.hold_in(&Self::transport()?)
    }

    pub(super) fn hold_in(&self, transport: &CompositorTransport) -> Option<Rc<VideoFrameHold>> {
        let planar = self.planar.as_ref()?;
        transport.register_video_frame(&planar.registration, || self.video_planes(planar.color))
    }
}
