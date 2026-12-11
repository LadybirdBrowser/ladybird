/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::hdr10_plus::{HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE, hdr10_plus_maximum_scene_luminance};
use crate::codecs::rbsp_bit_reader::RBSPBitReader;
use crate::color::color_metadata::{
    Chromaticity, ColorMetadata, ContentLightLevelInformation, MasteringDisplayColorVolume,
};
use crate::gfx::AlphaType;

const USER_DATA_REGISTERED_ITU_T_T35_PAYLOAD_TYPE: u32 = 4;
const MASTERING_DISPLAY_COLOUR_VOLUME_PAYLOAD_TYPE: u32 = 137;
const CONTENT_LIGHT_LEVEL_INFORMATION_PAYLOAD_TYPE: u32 = 144;
const MASTERING_DISPLAY_COLOUR_VOLUME_PAYLOAD_SIZE: u32 = 24;
const CONTENT_LIGHT_LEVEL_INFORMATION_PAYLOAD_SIZE: u32 = 4;

// ITU-T H.265 (07/2024), 7.3.5: payloadType and payloadSize are a run of 0xFF bytes added to the byte ending it.
fn read_sei_message_value(reader: &mut RBSPBitReader<'_>) -> Option<u32> {
    let mut value: u32 = 0;
    loop {
        let byte = reader.read_bits::<u8>(8);
        if reader.has_overrun() {
            return None;
        }
        value = value.checked_add(u32::from(byte))?;
        if byte != 0xFF {
            return Some(value);
        }
    }
}

// ITU-T H.265 (07/2024), D.3.28: values outside these ranges are unknown or unspecified.
const MINIMUM_CHROMATICITY_CODE: u16 = 5;
const MAXIMUM_CHROMATICITY_X_CODE: u16 = 37_000;
const MAXIMUM_CHROMATICITY_Y_CODE: u16 = 42_000;
const MINIMUM_MAXIMUM_LUMINANCE_CODE: u32 = 50_000;
const MAXIMUM_MAXIMUM_LUMINANCE_CODE: u32 = 100_000_000;
const MAXIMUM_MINIMUM_LUMINANCE_CODE: u32 = 50_000;

fn read_mastering_display_color_volume(reader: &mut RBSPBitReader<'_>) -> Option<MasteringDisplayColorVolume> {
    let chromaticity_units_per_unit: f32 = 50_000.0;
    let luminance_units_per_candela_per_square_metre: f32 = 10_000.0;
    let mut is_specified = true;
    let mut read_chromaticity = |reader: &mut RBSPBitReader<'_>| {
        let x = reader.read_bits::<u16>(16);
        let y = reader.read_bits::<u16>(16);
        if !(MINIMUM_CHROMATICITY_CODE..=MAXIMUM_CHROMATICITY_X_CODE).contains(&x)
            || !(MINIMUM_CHROMATICITY_CODE..=MAXIMUM_CHROMATICITY_Y_CODE).contains(&y)
        {
            is_specified = false;
        }
        Chromaticity {
            x: f32::from(x) / chromaticity_units_per_unit,
            y: f32::from(y) / chromaticity_units_per_unit,
        }
    };

    let mut volume = MasteringDisplayColorVolume {
        // The primaries are coded green, blue, then red, the order SMPTE ST 2086 lists them in.
        green: read_chromaticity(reader),
        blue: read_chromaticity(reader),
        red: read_chromaticity(reader),
        white_point: read_chromaticity(reader),
        ..MasteringDisplayColorVolume::default()
    };
    let maximum_luminance = reader.read_bits::<u32>(32);
    let minimum_luminance = reader.read_bits::<u32>(32);
    if !(MINIMUM_MAXIMUM_LUMINANCE_CODE..=MAXIMUM_MAXIMUM_LUMINANCE_CODE).contains(&maximum_luminance) {
        is_specified = false;
    }
    // A minimum of zero is out of range too, but Blu-ray releases use it, so it is accepted as FFmpeg accepts it.
    if minimum_luminance > MAXIMUM_MINIMUM_LUMINANCE_CODE || minimum_luminance >= maximum_luminance {
        is_specified = false;
    }
    if !is_specified {
        return None;
    }
    volume.maximum_luminance = maximum_luminance as f32 / luminance_units_per_candela_per_square_metre;
    volume.minimum_luminance = minimum_luminance as f32 / luminance_units_per_candela_per_square_metre;
    Some(volume)
}

fn read_hdr10_plus_maximum_scene_luminance(reader: &mut RBSPBitReader<'_>, payload_size: u32) -> Option<f32> {
    assert!(payload_size as usize <= HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE);
    let mut message = [0u8; HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE];
    for byte in message.iter_mut().take(payload_size as usize) {
        *byte = reader.read_bits::<u8>(8);
    }
    hdr10_plus_maximum_scene_luminance(&message[..payload_size as usize])
}

fn read_content_light_level_information(reader: &mut RBSPBitReader<'_>) -> ContentLightLevelInformation {
    ContentLightLevelInformation {
        maximum_content_light_level: reader.read_bits::<u16>(16),
        maximum_frame_average_light_level: reader.read_bits::<u16>(16),
    }
}

// ITU-T H.265 (07/2024), 7.3.2.4: sei_rbsp().
// The payload is an H.264 or H.265 SEI NAL unit without its header, with its emulation prevention bytes still in place.
pub fn high_dynamic_range_metadata_of_sei_payload(escaped_sei_payload: &[u8]) -> ColorMetadata {
    let mut metadata = ColorMetadata::default();
    let mut reader = RBSPBitReader::new(escaped_sei_payload);

    // The last byte holds the RBSP trailing bits rather than the start of another message.
    while reader.remaining_byte_count() > 1 {
        let payload_type = read_sei_message_value(&mut reader);
        let payload_size = read_sei_message_value(&mut reader);
        let (Some(payload_type), Some(payload_size)) = (payload_type, payload_size) else {
            break;
        };
        if payload_size as usize > reader.remaining_byte_count() {
            break;
        }

        let mut volume = None;
        let mut information = None;
        let mut maximum_scene_luminance = None;
        let mut unread_payload_size = payload_size;
        if payload_type == USER_DATA_REGISTERED_ITU_T_T35_PAYLOAD_TYPE
            && unread_payload_size as usize <= HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE
        {
            maximum_scene_luminance = read_hdr10_plus_maximum_scene_luminance(&mut reader, unread_payload_size);
            unread_payload_size = 0;
        } else if payload_type == MASTERING_DISPLAY_COLOUR_VOLUME_PAYLOAD_TYPE
            && unread_payload_size >= MASTERING_DISPLAY_COLOUR_VOLUME_PAYLOAD_SIZE
        {
            volume = read_mastering_display_color_volume(&mut reader);
            unread_payload_size = unread_payload_size.wrapping_sub(MASTERING_DISPLAY_COLOUR_VOLUME_PAYLOAD_SIZE);
        } else if payload_type == CONTENT_LIGHT_LEVEL_INFORMATION_PAYLOAD_TYPE
            && unread_payload_size >= CONTENT_LIGHT_LEVEL_INFORMATION_PAYLOAD_SIZE
        {
            information = Some(read_content_light_level_information(&mut reader));
            unread_payload_size = unread_payload_size.wrapping_sub(CONTENT_LIGHT_LEVEL_INFORMATION_PAYLOAD_SIZE);
        }
        reader.skip_bits((unread_payload_size as usize).wrapping_mul(8));
        // A message that runs into the RBSP trailing bits is missing some of its own.
        if reader.has_overrun() || reader.remaining_byte_count() == 0 {
            break;
        }

        if volume.is_some() {
            metadata.mastering_display_color_volume = volume;
        }
        if information.is_some() {
            metadata.content_light_level_information = information;
        }
        if maximum_scene_luminance.is_some() {
            metadata.maximum_scene_luminance = maximum_scene_luminance;
        }
    }
    metadata
}

// ITU-T H.265 (07/2024), F.14.2.8: alpha_channel_info().
pub fn alpha_type_of_sei_payload(escaped_sei_payload: &[u8]) -> Option<AlphaType> {
    let alpha_channel_information_payload_type: u32 = 165;
    // ITU-T H.265 (07/2024), F.14.3.8: with alpha_channel_use_idc equal to 1, the colour is not to be multiplied by
    // the alpha to blend it, as it has been already.
    let alpha_channel_use_without_multiplying: u8 = 1;

    let mut alpha_type = None;
    let mut reader = RBSPBitReader::new(escaped_sei_payload);
    while reader.remaining_byte_count() > 1 {
        let payload_type = read_sei_message_value(&mut reader);
        let payload_size = read_sei_message_value(&mut reader);
        let (Some(payload_type), Some(payload_size)) = (payload_type, payload_size) else {
            break;
        };
        if payload_size as usize > reader.remaining_byte_count() {
            break;
        }

        let mut unread_bit_count = (payload_size as usize).wrapping_mul(8);
        let mut alpha_type_of_message = None;
        if payload_type == alpha_channel_information_payload_type && unread_bit_count >= 4 {
            let alpha_channel_cancel_flag = reader.read_bit();
            let alpha_channel_use_idc = reader.read_bits::<u8>(3);
            unread_bit_count = unread_bit_count.wrapping_sub(4);
            alpha_type_of_message = Some(AlphaType::Unpremultiplied);
            if !alpha_channel_cancel_flag && alpha_channel_use_idc == alpha_channel_use_without_multiplying {
                alpha_type_of_message = Some(AlphaType::Premultiplied);
            }
        }
        reader.skip_bits(unread_bit_count);
        // A message that runs into the RBSP trailing bits is missing some of its own.
        if reader.has_overrun() || reader.remaining_byte_count() == 0 {
            break;
        }
        if alpha_type_of_message.is_some() {
            alpha_type = alpha_type_of_message;
        }
    }
    alpha_type
}
