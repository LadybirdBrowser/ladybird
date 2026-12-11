/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::codec_id::CodecID;

// Libraries/LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderShim.h declares the same functions.
unsafe extern "C" {
    fn ladybird_media_vulkan_video_device_exists() -> bool;
    fn ladybird_media_vulkan_video_device_decodes(
        codec_id: CodecID,
        profile: u8,
        bit_depth: u8,
        library_version: u32,
        checks_exportable_format: bool,
    ) -> bool;
    #[cfg(test)]
    fn ladybird_media_vulkan_video_device_create_for_testing() -> bool;
}

// A decoder is created before its stream's format is known, and finds out whether its frames export once FFmpeg
// negotiates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChecksExportableFormat {
    No,
    Yes,
}

// A Vulkan device for decoding video into images that export as dma-bufs. One serves every decoder in a process, and
// outlives every frame decoded on it.
pub struct VulkanVideoDevice(());

impl VulkanVideoDevice {
    // None unless the process has created its device.
    pub fn the() -> Option<VulkanVideoDevice> {
        // SAFETY: The function only reads whether the process has created its device.
        if !unsafe { ladybird_media_vulkan_video_device_exists() } {
            return None;
        }
        Some(VulkanVideoDevice(()))
    }

    // Whether the device decodes the codec's 4:2:0 profile, as the codec's bitstream numbers it, at the bit depth
    // through a library of the libavcodec version.
    pub fn decodes(
        &self,
        codec_id: CodecID,
        profile: u8,
        bit_depth: u8,
        library_version: u32,
        checks_exportable_format: ChecksExportableFormat,
    ) -> bool {
        // SAFETY: The function only queries the process's device.
        unsafe {
            ladybird_media_vulkan_video_device_decodes(
                codec_id,
                profile,
                bit_depth,
                library_version,
                checks_exportable_format == ChecksExportableFormat::Yes,
            )
        }
    }
}

// Creates the process's device on the first of the machine's Vulkan devices that it can be created on, unless there is
// one. Returns whether the process has a device.
#[cfg(test)]
pub fn create_vulkan_video_device_for_testing() -> bool {
    // SAFETY: The function takes nothing, and serializes the creation of the process's device.
    unsafe { ladybird_media_vulkan_video_device_create_for_testing() }
}
