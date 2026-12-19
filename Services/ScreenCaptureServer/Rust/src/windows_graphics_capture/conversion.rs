/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How a stream turns the BGRA textures that Windows.Graphics.Capture delivers into its frames of 8-bit 4:2:0 pixels.
//!
//! Where the driver has a video processor, the GPU scales the part of the texture that shows the source and converts
//! it to NV12 by the matrix of BT.601 in limited range, and only the NV12 pixels are copied back, whose chroma is split
//! into planes as they are copied into the frame. Elsewhere the BGRA pixels of the source are copied back, and scaled
//! and converted on the CPU. Either way the GPU is only asked to start the work as the frame arrives, and the stream
//! reads the result back on a thread of its own once the GPU is done.

use crate::pixels::{ChannelOrder, PixelRegion, convert_rgb, copy_nv12};
use crate::windows_graphics_capture::device::{CaptureDevice, VideoProcessing};
use libmedia_rust::gfx::Size;
use libmedia_rust::picture_feed::i420_planes::I420Planes;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, RECT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT,
    D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11Texture2D,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601, DXGI_FORMAT,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;

/// The textures that a conversion reads back from, so that the GPU can fill one while another is read.
const STAGING_TEXTURES: usize = 2;

/// How long a readback waits for the GPU before the frame is given up.
const LONGEST_WAIT_FOR_THE_GPU: Duration = Duration::from_secs(1);
const WAIT_BETWEEN_LOOKS_AT_THE_GPU: Duration = Duration::from_micros(250);

/// What a conversion is for: textures of a size, of which the part at the top left of a size shows the source, and
/// frames of a size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConversionSizes {
    pub texture: Size<u32>,
    pub source: Size<u32>,
    pub frame: Size<u32>,
}

// NV12 has a chroma sample for every two pixels each way, so its textures have even dimensions. A frame with an odd
// dimension, which only a single pixel has, takes the top left of a texture one larger.
fn even(dimension: u32) -> u32 {
    dimension.saturating_add(dimension & 1)
}

fn rect_of(size: Size<u32>) -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: i32::try_from(size.width()).unwrap_or(i32::MAX),
        bottom: i32::try_from(size.height()).unwrap_or(i32::MAX),
    }
}

fn create_texture(
    device: &ID3D11Device,
    size: Size<u32>,
    format: DXGI_FORMAT,
    is_for_reading_back: bool,
) -> windows::core::Result<ID3D11Texture2D> {
    let description = D3D11_TEXTURE2D_DESC {
        Width: size.width(),
        Height: size.height(),
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: if is_for_reading_back {
            D3D11_USAGE_STAGING
        } else {
            D3D11_USAGE_DEFAULT
        },
        BindFlags: if is_for_reading_back {
            0
        } else {
            D3D11_BIND_RENDER_TARGET.0 as u32
        },
        CPUAccessFlags: if is_for_reading_back {
            D3D11_CPU_ACCESS_READ.0 as u32
        } else {
            0
        },
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: The description and the texture are locals that outlive the call.
    unsafe { device.CreateTexture2D(&raw const description, None, Some(&raw mut texture))? };
    texture.ok_or_else(|| windows::core::Error::from(E_FAIL))
}

struct VideoProcessor {
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    output: ID3D11Texture2D,
    output_view: ID3D11VideoProcessorOutputView,
}

impl VideoProcessor {
    fn create(
        device: &ID3D11Device,
        video_processing: &VideoProcessing,
        sizes: ConversionSizes,
    ) -> windows::core::Result<Self> {
        let output_size = Size::new(even(sizes.frame.width()), even(sizes.frame.height()));
        let some_frame_rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: some_frame_rate,
            InputWidth: sizes.texture.width(),
            InputHeight: sizes.texture.height(),
            OutputFrameRate: some_frame_rate,
            OutputWidth: output_size.width(),
            OutputHeight: output_size.height(),
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // SAFETY: Every argument is alive for the calls.
        unsafe {
            let enumerator = video_processing
                .device
                .CreateVideoProcessorEnumerator(&raw const content)?;
            let takes_bgra = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM)?
                & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32
                != 0;
            let makes_nv12 = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_NV12)?
                & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32
                != 0;
            if !takes_bgra || !makes_nv12 {
                return Err(E_NOTIMPL.into());
            }
            let processor = video_processing.device.CreateVideoProcessor(&enumerator, 0)?;
            let output = create_texture(device, output_size, DXGI_FORMAT_NV12, false)?;
            let output_view_description = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut output_view = None;
            video_processing.device.CreateVideoProcessorOutputView(
                &output,
                &enumerator,
                &raw const output_view_description,
                Some(&raw mut output_view),
            )?;
            let output_view = output_view.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

            let context = &video_processing.context;
            context.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&rect_of(sizes.source)));
            context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&rect_of(sizes.frame)));
            context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&rect_of(output_size)));
            match &video_processing.context_with_color_spaces {
                Some(context) => {
                    context.VideoProcessorSetStreamColorSpace1(&processor, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
                    context.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601);
                }
                None => {
                    // RGB in full range, and YCbCr by the matrix of BT.601 in the nominal range of 16 to 235.
                    const RGB_IN_FULL_RANGE: u32 = 0;
                    const YCBCR_BY_BT601_IN_LIMITED_RANGE: u32 = 1 << 4;
                    context.VideoProcessorSetStreamColorSpace(
                        &processor,
                        0,
                        &D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                            _bitfield: RGB_IN_FULL_RANGE,
                        },
                    );
                    context.VideoProcessorSetOutputColorSpace(
                        &processor,
                        &D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                            _bitfield: YCBCR_BY_BT601_IN_LIMITED_RANGE,
                        },
                    );
                }
            }
            Ok(Self {
                enumerator,
                processor,
                output,
                output_view,
            })
        }
    }

    fn convert(&self, video_processing: &VideoProcessing, texture: &ID3D11Texture2D) -> windows::core::Result<()> {
        let input_view_description = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut input_view: Option<ID3D11VideoProcessorInputView> = None;
        // SAFETY: Every argument is alive for the calls, and the view that the stream lends the call is released once,
        // after it.
        unsafe {
            video_processing.device.CreateVideoProcessorInputView(
                texture,
                &self.enumerator,
                &raw const input_view_description,
                Some(&raw mut input_view),
            )?;
            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input_view),
                ..Default::default()
            }];
            let result = video_processing
                .context
                .VideoProcessorBlt(&self.processor, &self.output_view, 0, &streams);
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
            result
        }
    }
}

/// The textures that a conversion has free to read back from.
struct StagingTextures(Mutex<Vec<ID3D11Texture2D>>);

impl StagingTextures {
    fn take(&self) -> Option<ID3D11Texture2D> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).pop()
    }

    fn give_back(&self, texture: ID3D11Texture2D) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(texture);
    }
}

#[derive(Clone, Copy)]
enum StagingLayout {
    /// NV12 of the height, whose chroma rows follow its luma rows.
    Nv12 { height: u32 },
    /// The BGRA pixels of the source, of the size.
    Bgra { size: Size<u32> },
}

pub struct Conversion {
    sizes: ConversionSizes,
    video_processor: Option<VideoProcessor>,
    staging_textures: Arc<StagingTextures>,
}

#[derive(Debug)]
pub enum ReadbackError {
    GaveUp,
    TooSmall,
    Windows(windows::core::Error),
}

/// A frame that the GPU is converting or copying, which is read back once it is done.
pub struct Readback {
    staging_texture: Option<ID3D11Texture2D>,
    staging_textures: Arc<StagingTextures>,
    layout: StagingLayout,
}

impl Drop for Readback {
    fn drop(&mut self) {
        if let Some(texture) = self.staging_texture.take() {
            self.staging_textures.give_back(texture);
        }
    }
}

impl Readback {
    /// Waits for the GPU, unless the stream gives up on the frame first, and copies the frame into the planes, which
    /// have the size of the frames of the conversion.
    pub fn read_into(
        &self,
        device: &CaptureDevice,
        planes: &mut I420Planes<'_>,
        gives_up: impl Fn() -> bool,
    ) -> Result<(), ReadbackError> {
        let Some(texture) = &self.staging_texture else {
            return Err(ReadbackError::GaveUp);
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let gives_up_at = Instant::now().checked_add(LONGEST_WAIT_FOR_THE_GPU);
        loop {
            // SAFETY: The texture and the mapping are alive for the call.
            let result = unsafe {
                device.context.Map(
                    texture,
                    0,
                    D3D11_MAP_READ,
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                    Some(&raw mut mapped),
                )
            };
            match result {
                Ok(()) => break,
                Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                    if gives_up() || gives_up_at.is_none_or(|gives_up_at| Instant::now() >= gives_up_at) {
                        return Err(ReadbackError::GaveUp);
                    }
                    std::thread::sleep(WAIT_BETWEEN_LOOKS_AT_THE_GPU);
                }
                Err(error) => return Err(ReadbackError::Windows(error)),
            }
        }

        let pitch = mapped.RowPitch as usize;
        let data = mapped.pData.cast::<u8>().cast_const();
        let is_copied = match self.layout {
            StagingLayout::Nv12 { height } => {
                let luma_bytes = pitch.saturating_mul(height as usize);
                let chroma_bytes = pitch.saturating_mul(height.div_ceil(2) as usize);
                // SAFETY: A mapped NV12 texture has its rows of luma, and then half as many rows of chroma, each the
                // pitch apart, and stays mapped until it is unmapped below.
                let (luma, chroma) = unsafe {
                    (
                        ak::slice_from_raw_parts(data, luma_bytes),
                        ak::slice_from_raw_parts(data.add(luma_bytes), chroma_bytes),
                    )
                };
                copy_nv12(luma, pitch, chroma, pitch, planes)
            }
            StagingLayout::Bgra { size } => {
                let bytes = pitch
                    .saturating_mul((size.height() as usize).saturating_sub(1))
                    .saturating_add((size.width() as usize).saturating_mul(4));
                // SAFETY: A mapped texture has its rows, each the pitch apart, and the last as wide as its pixels, and
                // stays mapped until it is unmapped below.
                let bgra = unsafe { ak::slice_from_raw_parts(data, bytes) };
                convert_rgb(
                    bgra,
                    pitch,
                    ChannelOrder::Bgr,
                    PixelRegion::whole(size),
                    planes,
                    &mut Vec::new(),
                )
            }
        };
        // SAFETY: The texture was mapped above.
        unsafe { device.context.Unmap(texture, 0) };
        if is_copied {
            Ok(())
        } else {
            Err(ReadbackError::TooSmall)
        }
    }
}

impl Conversion {
    /// A conversion on the GPU, unless the GPU cannot make it, in which case the BGRA pixels are converted on the CPU.
    pub fn create(device: &CaptureDevice, sizes: ConversionSizes) -> windows::core::Result<Self> {
        let video_processor =
            device.video_processing.as_ref().and_then(|video_processing| {
                match VideoProcessor::create(&device.device, video_processing, sizes) {
                    Ok(video_processor) => Some(video_processor),
                    Err(error) => {
                        ak::warnln!("ScreenCaptureServer: Converting frames on the CPU, as the GPU cannot: {error}");
                        None
                    }
                }
            });
        let (staging_size, staging_format) = match &video_processor {
            Some(_) => (
                Size::new(even(sizes.frame.width()), even(sizes.frame.height())),
                DXGI_FORMAT_NV12,
            ),
            None => (sizes.source, DXGI_FORMAT_B8G8R8A8_UNORM),
        };
        let staging_textures = (0..STAGING_TEXTURES)
            .map(|_| create_texture(&device.device, staging_size, staging_format, true))
            .collect::<windows::core::Result<Vec<_>>>()?;
        Ok(Self {
            sizes,
            video_processor,
            staging_textures: Arc::new(StagingTextures(Mutex::new(staging_textures))),
        })
    }

    pub fn sizes(&self) -> ConversionSizes {
        self.sizes
    }

    /// Has the GPU convert or copy the texture of a frame, and returns what reads the result back, or None if every
    /// staging texture is still being read back.
    pub fn start(&self, device: &CaptureDevice, texture: &ID3D11Texture2D) -> windows::core::Result<Option<Readback>> {
        let Some(staging_texture) = self.staging_textures.take() else {
            return Ok(None);
        };
        let readback = |layout| Readback {
            staging_texture: Some(staging_texture.clone()),
            staging_textures: self.staging_textures.clone(),
            layout,
        };
        let readback = match (&self.video_processor, &device.video_processing) {
            (Some(video_processor), Some(video_processing)) => {
                let readback = readback(StagingLayout::Nv12 {
                    height: even(self.sizes.frame.height()),
                });
                video_processor.convert(video_processing, texture)?;
                // SAFETY: Both textures are alive, and of the same size and format.
                unsafe { device.context.CopyResource(&staging_texture, &video_processor.output) };
                readback
            }
            _ => {
                let readback = readback(StagingLayout::Bgra {
                    size: self.sizes.source,
                });
                let source = D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: self.sizes.source.width(),
                    bottom: self.sizes.source.height(),
                    back: 1,
                };
                // SAFETY: Both textures are alive, the box is within the texture of the frame, and the staging texture
                // has its size.
                unsafe {
                    device.context.CopySubresourceRegion(
                        &staging_texture,
                        0,
                        0,
                        0,
                        0,
                        texture,
                        0,
                        Some(&raw const source),
                    );
                };
                readback
            }
        };
        // SAFETY: The context is alive.
        unsafe { device.context.Flush() };
        Ok(Some(readback))
    }
}
