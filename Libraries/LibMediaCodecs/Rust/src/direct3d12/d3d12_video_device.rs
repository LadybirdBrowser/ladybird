/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gpu_device_failure::end_process_after_gpu_device_failure;
use ak::error::{Error, ErrorOr};
use libipc_rust::wire::File;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::{h264, h265};
use libmedia_rust::gfx::IntSize;
use libmedia_rust::video_surface::VideoSurface;
use std::ffi::c_void;
use std::hash::{BuildHasher, RandomState};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::{GENERIC_ALL, S_OK};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE, ID3D12Device, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
use windows::core::{Interface, PCWSTR};

// Libraries/LibMediaCodecs/Direct3D12/D3D12VideoDevice.h declares the same structure and functions.
#[repr(C)]
struct FfiD3D12VideoDevice {
    device: *mut c_void,
    decodable_profiles: u32,
}

const _: () = assert!(size_of::<FfiD3D12VideoDevice>() == 16);
const _: () = assert!(std::mem::offset_of!(FfiD3D12VideoDevice, decodable_profiles) == 8);

unsafe extern "C" {
    fn ladybird_media_d3d12_video_device(device: *mut FfiD3D12VideoDevice) -> bool;
    #[cfg(test)]
    fn ladybird_media_d3d12_video_device_create_for_testing() -> bool;
}

// Each value is the profile's bit in decodable_profiles, which LibMediaCodecs/Direct3D12/D3D12VideoDevice.cpp asserts.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DecodeProfile {
    VP9 = 0,
    VP9Profile2TenBit = 1,
    AV1 = 2,
    AV1TenBit = 3,
    H264 = 4,
    HEVCMain = 5,
    HEVCMain10 = 6,
}

fn decode_profile_for(codec: &ParsedCodec) -> Option<DecodeProfile> {
    match codec.codec_id() {
        CodecID::VP9 => {
            let Some(parameters) = codec.vp9_parameters() else {
                return Some(DecodeProfile::VP9);
            };
            if parameters.profile == 0 {
                return Some(DecodeProfile::VP9);
            }
            if parameters.profile == 2 && parameters.bit_depth == 10 {
                return Some(DecodeProfile::VP9Profile2TenBit);
            }
            None
        }
        CodecID::AV1 => {
            let Some(parameters) = codec.av1_parameters() else {
                return Some(DecodeProfile::AV1);
            };
            if parameters.profile != 0 || parameters.bit_depth > 10 {
                return None;
            }
            if parameters.bit_depth > 8 {
                return Some(DecodeProfile::AV1TenBit);
            }
            Some(DecodeProfile::AV1)
        }
        CodecID::H264 => {
            let Some(parameters) = codec.h264_parameters() else {
                return Some(DecodeProfile::H264);
            };
            let profile = parameters.profile();
            if !matches!(
                profile,
                Some(h264::Profile::Baseline | h264::Profile::Main | h264::Profile::High)
            ) {
                return None;
            }
            Some(DecodeProfile::H264)
        }
        CodecID::H265 => {
            let Some(parameters) = codec.h265_parameters() else {
                return Some(DecodeProfile::HEVCMain);
            };
            let profile = parameters.profile();
            if profile == Some(h265::Profile::Main) {
                return Some(DecodeProfile::HEVCMain);
            }
            if profile == Some(h265::Profile::Main10) {
                return Some(DecodeProfile::HEVCMain10);
            }
            None
        }
        _ => None,
    }
}

// A Direct3D 12 device for decoding video into textures that another process samples. One serves every decoder in a
// process, and outlives every frame decoded on it.
pub struct D3D12VideoDevice {
    device: *mut c_void,
    // One bit for each DecodeProfile that the driver decodes.
    decodable_profiles: u32,
}

impl D3D12VideoDevice {
    // The device is created before the sandbox applies, and is never destroyed.
    pub fn the() -> Option<D3D12VideoDevice> {
        let mut device = FfiD3D12VideoDevice {
            device: std::ptr::null_mut(),
            decodable_profiles: 0,
        };
        // SAFETY: The function writes the description of the process's device, if there is one.
        if !unsafe { ladybird_media_d3d12_video_device(&raw mut device) } || device.device.is_null() {
            return None;
        }
        Some(D3D12VideoDevice {
            device: device.device,
            decodable_profiles: device.decodable_profiles,
        })
    }

    pub fn device(&self) -> &ID3D12Device {
        // SAFETY: The process never destroys its device, so the borrowed pointer stays valid.
        unsafe { ID3D12Device::from_raw_borrowed(&self.device) }.unwrap()
    }

    // Whether the driver decodes the stream's profile at its bit depth, into NV12 or P010.
    pub fn decodes(&self, codec: &ParsedCodec) -> bool {
        let Some(decode_profile) = decode_profile_for(codec) else {
            return false;
        };
        (self.decodable_profiles & (1u32 << (decode_profile as u8))) != 0
    }

    // No decoder can recover from the device being removed, so the process ends once it has been.
    pub fn end_process_if_removed(&self) {
        let device = self.device();
        // SAFETY: device() borrows the process's device, which is never destroyed, and the method takes nothing.
        let reason = unsafe { (Interface::vtable(device).GetDeviceRemovedReason)(Interface::as_raw(device)) };
        if reason != S_OK {
            end_process_after_gpu_device_failure(&format!(
                "The Direct3D 12 device was removed with reason {:#x}",
                reason.0 as u32
            ));
        }
    }

    // Shares an NV12 or P010 texture that frames are decoded into, so that another process can sample it.
    pub fn share_texture(&self, texture: &ID3D12Resource) -> Result<VideoSurface, String> {
        let bit_depth = Self::bit_depth_of_video_texture(texture).map_err(|error| error.to_string())?;

        // SAFETY: The process never destroys its device, `texture` holds a reference, and this owns the new handle.
        let shared_handle = unsafe {
            self.device()
                .CreateSharedHandle(texture, None, GENERIC_ALL.0, PCWSTR::null())
        }
        .map_err(|error| error.to_string())?;
        // SAFETY: CreateSharedHandle() returned a new handle, which nothing else owns.
        let shared_handle = unsafe { OwnedHandle::from_raw_handle(shared_handle.0) };

        // SAFETY: The borrowed `texture` holds a reference to the resource.
        let description = unsafe { texture.GetDesc() };
        let size = IntSize::new(description.Width as i32, description.Height as i32);
        let id = RandomState::new().hash_one(texture.as_raw() as usize);
        VideoSurface::create_from_shared_texture(id, File(shared_handle.into()), size, bit_depth)
            .map_err(|error| error.to_string())
    }

    // Fails unless the texture is a single NV12 or P010 texture that can be sampled.
    pub fn bit_depth_of_video_texture(texture: &ID3D12Resource) -> ErrorOr<u8> {
        // SAFETY: The borrowed `texture` holds a reference to the resource.
        let description = unsafe { texture.GetDesc() };
        if description.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || description.DepthOrArraySize != 1 {
            return Err(Error::from_string_literal(
                "A video texture must be a single 2D texture",
            ));
        }
        if description.MipLevels != 1 || description.SampleDesc.Count != 1 {
            return Err(Error::from_string_literal(
                "A video texture must have one mip level and one sample",
            ));
        }
        if (description.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0) != 0 {
            return Err(Error::from_string_literal(
                "A video texture must be one that shaders can sample",
            ));
        }
        if description.Format == DXGI_FORMAT_NV12 {
            return Ok(8);
        }
        if description.Format == DXGI_FORMAT_P010 {
            return Ok(10);
        }
        Err(Error::from_string_literal("A video texture must be NV12 or P010"))
    }
}

// Creates the process's device on the adapter that the Compositor paints on, unless there is one. Returns whether the
// process has a device.
#[cfg(test)]
pub fn create_d3d12_video_device_for_testing() -> bool {
    // SAFETY: The function takes nothing, and serializes the creation of the process's device.
    unsafe { ladybird_media_d3d12_video_device_create_for_testing() }
}
