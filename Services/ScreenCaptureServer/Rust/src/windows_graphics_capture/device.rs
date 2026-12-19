/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Direct3D device that the streams of a backend capture frames on and convert them with, which is made before the
//! sandbox applies. Its immediate context is shared by the threads of the streams, which Direct3D serializes.

use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11VideoContext, ID3D11VideoContext1,
    ID3D11VideoDevice,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::core::Interface;

/// What converts frames on the GPU, where the driver has a video processor.
pub struct VideoProcessing {
    pub device: ID3D11VideoDevice,
    pub context: ID3D11VideoContext,
    /// Where the driver can be told the colour spaces of DXGI, which describe the conversion fully.
    pub context_with_color_spaces: Option<ID3D11VideoContext1>,
}

pub struct CaptureDevice {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    /// The device as Windows.Graphics.Capture takes it.
    pub capture_device: IDirect3DDevice,
    pub video_processing: Option<VideoProcessing>,
}

// SAFETY: Every thread of this process that uses the device is in the multithreaded apartment, the main thread and
// those of the streams by CoIncrementMTAUsage(), and those that deliver frames by being the system's, and Direct3D
// serializes the use of the immediate context, as SetMultithreadProtected() asks.
unsafe impl Send for CaptureDevice {}
// SAFETY: As for Send.
unsafe impl Sync for CaptureDevice {}

fn create_hardware_device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    const FEATURE_LEVELS: [D3D_FEATURE_LEVEL; 4] = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    // A driver without video processing still captures, and its frames are converted on the CPU.
    let flags_to_try: [D3D11_CREATE_DEVICE_FLAG; 2] = [
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    ];
    let mut last_error = None;
    for flags in flags_to_try {
        let mut device = None;
        let mut context = None;
        // SAFETY: The device and context are locals that the call writes to.
        let result = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                flags,
                Some(&FEATURE_LEVELS),
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )
        };
        match (result, device, context) {
            (Ok(()), Some(device), Some(context)) => return Ok((device, context)),
            (Err(error), _, _) => last_error = Some(error),
            _ => {}
        }
    }
    Err(last_error.unwrap_or_else(windows::core::Error::empty))
}

fn video_processing_of(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Option<VideoProcessing> {
    Some(VideoProcessing {
        device: device.cast().ok()?,
        context: context.cast().ok()?,
        context_with_color_spaces: context.cast().ok(),
    })
}

impl CaptureDevice {
    pub fn create() -> windows::core::Result<Self> {
        let (device, context) = create_hardware_device()?;
        // SAFETY: The device is alive.
        unsafe {
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        }
        let dxgi_device: IDXGIDevice = device.cast()?;
        // SAFETY: The device is alive.
        let capture_device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)? }.cast()?;
        let video_processing = video_processing_of(&device, &context);
        Ok(Self {
            device,
            context,
            capture_device,
            video_processing,
        })
    }
}
