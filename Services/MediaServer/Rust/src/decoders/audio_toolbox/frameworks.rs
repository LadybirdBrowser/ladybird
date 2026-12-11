/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The C functions and constants of AudioToolbox that the decoder calls, and the conversion of CoreAudio channel layouts
// in LibMediaCodecs/AudioToolbox/CoreAudioChannelLayoutFFI.h. Only what is called is declared.

use crate::decoders::ffi::FfiError;
use libaudio_rust::channel_map::ChannelMap;
use std::ffi::c_void;
use std::mem::offset_of;

pub type OSStatus = i32;
pub type AudioFormatID = u32;
pub type AudioFormatFlags = u32;
pub type AudioFormatPropertyID = u32;
pub type AudioConverterPropertyID = u32;

#[repr(C)]
pub struct OpaqueAudioConverter {
    opaque: [u8; 0],
}

pub type AudioConverterRef = *mut OpaqueAudioConverter;

pub const NO_ERR: OSStatus = 0;

const fn four_character_code(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

pub const K_AUDIO_FORMAT_LINEAR_PCM: AudioFormatID = four_character_code(b"lpcm");
pub const K_AUDIO_FORMAT_MPEG4_AAC: AudioFormatID = four_character_code(b"aac ");
pub const K_AUDIO_FORMAT_MPEG4_AAC_HE: AudioFormatID = four_character_code(b"aach");
pub const K_AUDIO_FORMAT_MPEG4_AAC_LD: AudioFormatID = four_character_code(b"aacl");
pub const K_AUDIO_FORMAT_MPEG4_AAC_ELD: AudioFormatID = four_character_code(b"aace");
pub const K_AUDIO_FORMAT_MPEG4_AAC_HE_V2: AudioFormatID = four_character_code(b"aacp");

pub const K_AUDIO_FORMAT_FLAG_IS_FLOAT: AudioFormatFlags = 1 << 0;
pub const K_AUDIO_FORMAT_FLAG_IS_PACKED: AudioFormatFlags = 1 << 3;
pub const K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED: AudioFormatFlags = 1 << 5;
pub const K_AUDIO_FORMAT_FLAGS_NATIVE_FLOAT_PACKED: AudioFormatFlags =
    K_AUDIO_FORMAT_FLAG_IS_FLOAT | K_AUDIO_FORMAT_FLAG_IS_PACKED;

pub const K_AUDIO_FORMAT_PROPERTY_FORMAT_INFO: AudioFormatPropertyID = four_character_code(b"fmti");
pub const K_AUDIO_FORMAT_PROPERTY_FORMAT_LIST: AudioFormatPropertyID = four_character_code(b"flst");
pub const K_AUDIO_FORMAT_PROPERTY_DECODERS: AudioFormatPropertyID = four_character_code(b"avde");

pub const K_AUDIO_CONVERTER_DECOMPRESSION_MAGIC_COOKIE: AudioConverterPropertyID = four_character_code(b"dmgc");
pub const K_AUDIO_CONVERTER_OUTPUT_CHANNEL_LAYOUT: AudioConverterPropertyID = four_character_code(b"ocl ");
pub const K_AUDIO_CONVERTER_CURRENT_OUTPUT_STREAM_DESCRIPTION: AudioConverterPropertyID = four_character_code(b"acod");
pub const K_AUDIO_CONVERTER_CURRENT_INPUT_STREAM_DESCRIPTION: AudioConverterPropertyID = four_character_code(b"acid");

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioStreamBasicDescription {
    pub sample_rate: f64,
    pub format_id: AudioFormatID,
    pub format_flags: AudioFormatFlags,
    pub bytes_per_packet: u32,
    pub frames_per_packet: u32,
    pub bytes_per_frame: u32,
    pub channels_per_frame: u32,
    pub bits_per_channel: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioStreamPacketDescription {
    pub start_offset: i64,
    pub variable_frames_in_packet: u32,
    pub data_byte_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AudioBuffer {
    pub number_channels: u32,
    pub data_byte_size: u32,
    pub data: *mut c_void,
}

impl Default for AudioBuffer {
    fn default() -> Self {
        Self {
            number_channels: 0,
            data_byte_size: 0,
            data: std::ptr::null_mut(),
        }
    }
}

// Ends in a single-element array that callers are expected to allocate past.
#[repr(C)]
pub struct AudioBufferList {
    pub number_buffers: u32,
    pub buffers: [AudioBuffer; 1],
}

#[repr(C)]
pub struct AudioFormatInfo {
    pub asbd: AudioStreamBasicDescription,
    pub magic_cookie: *const c_void,
    pub magic_cookie_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioFormatListItem {
    pub asbd: AudioStreamBasicDescription,
    pub channel_layout_tag: u32,
}

#[repr(C)]
pub struct AudioChannelDescription {
    pub channel_label: u32,
    pub channel_flags: u32,
    pub coordinates: [f32; 3],
}

#[repr(C)]
pub struct AudioChannelLayout {
    pub channel_layout_tag: u32,
    pub channel_bitmap: u32,
    pub number_channel_descriptions: u32,
    pub channel_descriptions: [AudioChannelDescription; 1],
}

const _: () = assert!(size_of::<AudioStreamBasicDescription>() == 40);
const _: () = assert!(size_of::<AudioStreamPacketDescription>() == 16);
const _: () = assert!(size_of::<AudioBuffer>() == 16);
const _: () = assert!(offset_of!(AudioBufferList, buffers) == 8);
const _: () = assert!(size_of::<AudioFormatInfo>() == 56);
const _: () = assert!(size_of::<AudioFormatListItem>() == 48);
const _: () = assert!(offset_of!(AudioChannelLayout, channel_descriptions) == 12);
const _: () = assert!(size_of::<AudioChannelLayout>() == 32);

pub type AudioConverterComplexInputDataProc = unsafe extern "C" fn(
    audio_converter: AudioConverterRef,
    number_data_packets: *mut u32,
    data: *mut AudioBufferList,
    data_packet_description: *mut *mut AudioStreamPacketDescription,
    user_data: *mut c_void,
) -> OSStatus;

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    pub fn AudioConverterNew(
        source_format: *const AudioStreamBasicDescription,
        destination_format: *const AudioStreamBasicDescription,
        audio_converter: *mut AudioConverterRef,
    ) -> OSStatus;
    pub fn AudioConverterDispose(audio_converter: AudioConverterRef) -> OSStatus;
    pub fn AudioConverterReset(audio_converter: AudioConverterRef) -> OSStatus;
    pub fn AudioConverterGetPropertyInfo(
        audio_converter: AudioConverterRef,
        property_id: AudioConverterPropertyID,
        size: *mut u32,
        writable: *mut u8,
    ) -> OSStatus;
    pub fn AudioConverterGetProperty(
        audio_converter: AudioConverterRef,
        property_id: AudioConverterPropertyID,
        property_data_size: *mut u32,
        property_data: *mut c_void,
    ) -> OSStatus;
    pub fn AudioConverterSetProperty(
        audio_converter: AudioConverterRef,
        property_id: AudioConverterPropertyID,
        property_data_size: u32,
        property_data: *const c_void,
    ) -> OSStatus;
    pub fn AudioConverterFillComplexBuffer(
        audio_converter: AudioConverterRef,
        input_data_proc: AudioConverterComplexInputDataProc,
        input_data_proc_user_data: *mut c_void,
        output_data_packet_size: *mut u32,
        output_data: *mut AudioBufferList,
        packet_description: *mut AudioStreamPacketDescription,
    ) -> OSStatus;

    pub fn AudioFormatGetPropertyInfo(
        property_id: AudioFormatPropertyID,
        specifier_size: u32,
        specifier: *const c_void,
        property_data_size: *mut u32,
    ) -> OSStatus;
    pub fn AudioFormatGetProperty(
        property_id: AudioFormatPropertyID,
        specifier_size: u32,
        specifier: *const c_void,
        property_data_size: *mut u32,
        property_data: *mut c_void,
    ) -> OSStatus;
}

unsafe extern "C" {
    pub fn ladybird_media_core_audio_channel_layout_to_channel_map(
        channel_layout: *const AudioChannelLayout,
        channel_layout_size: u32,
        channel_map: *mut ChannelMap,
    ) -> FfiError;
}
