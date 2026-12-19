/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::backend::{Backend, ChosenSource, Selection, SelectionError, SelectionResult};
use crate::chosen_source_payload::ChosenSourcePayload;
use crate::windows_graphics_capture::device::CaptureDevice;
use crate::windows_graphics_capture::source::{NativeSource, WindowsGraphicsCaptureSource};
use crate::windows_graphics_capture::source_watch::Sighting;
use libipc_rust::wire::File;
use std::sync::Arc;
use windows::Graphics::Capture::{GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::Com::Marshal::CoUnmarshalInterface;
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{CoIncrementMTAUsage, STREAM_SEEK_SET};

/// The backend that captures what the user chose in the browser's picker, through the capture items that Hub makes.
/// Windows makes those only for a process of medium integrity, which this process is not once its sandbox applies.
pub struct WindowsGraphicsCaptureBackend {
    device: Arc<CaptureDevice>,
}

fn unmarshal_capture_item(marshalled: &[u8]) -> windows::core::Result<GraphicsCaptureItem> {
    // SAFETY: The stream is made here and outlives the calls, and the bytes outlive the write.
    let item: GraphicsCaptureItem = unsafe {
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        stream
            .Write(
                marshalled.as_ptr().cast(),
                u32::try_from(marshalled.len()).unwrap_or(u32::MAX),
                None,
            )
            .ok()?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        CoUnmarshalInterface(&stream)?
    };
    // NB: An item that Hub no longer keeps still unmarshals, and only fails once it is called.
    item.Size()?;
    Ok(item)
}

impl WindowsGraphicsCaptureBackend {
    /// Called on the main thread before the sandbox applies, as the device and the classes of the system that capture
    /// are loaded here.
    pub fn create() -> Result<Self, String> {
        // NB: Every thread of this process that does not ask for an apartment of its own is in the multithreaded
        //     apartment from here on, which the capture items and the device are used from.
        // SAFETY: This only keeps the apartment for as long as the process runs.
        unsafe { CoIncrementMTAUsage() }.map_err(|error| format!("Could not use COM: {error}"))?;
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err("Windows.Graphics.Capture is not supported on this system".to_string());
        }
        let device = CaptureDevice::create().map_err(|error| format!("Could not create a Direct3D device: {error}"))?;
        if device.video_processing.is_none() {
            ak::warnln!("ScreenCaptureServer: The GPU has no video processor, so frames are converted on the CPU");
        }
        Ok(Self {
            device: Arc::new(device),
        })
    }
}

impl Backend for WindowsGraphicsCaptureBackend {
    // NB: On Windows the user chooses in the browser's own picker, which Hub hands this the choice of.
    fn use_chosen_source(&mut self, source: &ChosenSource, _: Option<File>) -> SelectionResult {
        let payload = ChosenSourcePayload::decode(&source.platform_payload).ok_or(SelectionError::Failed)?;
        let native = NativeSource::new(source.kind, payload.native_handle).ok_or(SelectionError::Failed)?;
        // A source that went while the user chose it, or a handle that names no source, is no source to capture.
        if native.sight() == Sighting::Gone {
            return Err(SelectionError::Failed);
        }
        let item = unmarshal_capture_item(payload.capture_item).map_err(|error| {
            ak::warnln!("ScreenCaptureServer: Could not take the capture item of the chosen source: {error}");
            SelectionError::Failed
        })?;
        let captured_source =
            WindowsGraphicsCaptureSource::new(native, item, self.device.clone()).map_err(|error| {
                ak::warnln!("ScreenCaptureServer: {error}");
                SelectionError::Failed
            })?;
        Ok(Selection {
            kind: source.kind,
            label: String::from_utf8_lossy(source.label.as_bytes()).into_owned(),
            source: Box::new(captured_source),
        })
    }
}
