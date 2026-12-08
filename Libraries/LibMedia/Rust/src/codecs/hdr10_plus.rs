/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;

// The largest HDR10+ ITU-T T.35 message, from its country code: the six bytes up to its application identifier, then
// the 907 that FFmpeg's AV_HDR_PLUS_MAX_PAYLOAD_SIZE allows for the rest.
pub const HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE: usize = 6 + 907;

const UNITED_STATES_COUNTRY_CODE: u8 = 0xB5;
const SAMSUNG_TERMINAL_PROVIDER_CODE: u16 = 0x003C;
const HDR10_PLUS_TERMINAL_PROVIDER_ORIENTED_CODE: u16 = 0x0001;
const HDR10_PLUS_APPLICATION_IDENTIFIER: u8 = 4;
const LATEST_APPLICATION_VERSION: u8 = 1;

// The corners, ellipse and overlap option of each processing window after the first, which covers the whole picture.
const PROCESSING_WINDOW_BIT_COUNT: usize = 153;
const TARGETED_SYSTEM_DISPLAY_MAXIMUM_LUMINANCE_BIT_COUNT: usize = 27;
const ACTUAL_PEAK_LUMINANCE_DIMENSION_BIT_COUNT: usize = 5;
const ACTUAL_PEAK_LUMINANCE_BIT_COUNT: usize = 4;
const MAXSCL_BIT_COUNT: usize = 17;
const MAXIMUM_MAXSCL: u32 = 100_000;

// The brightest colour component in the scene in cd/m², from an HDR10+ (SMPTE ST 2094-40) ITU-T T.35 message that
// begins with its country code. Empty for any other message, or one that gives no peak.
pub fn hdr10_plus_maximum_scene_luminance(t35_message: &[u8]) -> Option<f32> {
    let mut reader = BitReader::new(t35_message);
    if reader.read_bits::<u8>(8) != UNITED_STATES_COUNTRY_CODE {
        return None;
    }
    if reader.read_bits::<u16>(16) != SAMSUNG_TERMINAL_PROVIDER_CODE {
        return None;
    }
    if reader.read_bits::<u16>(16) != HDR10_PLUS_TERMINAL_PROVIDER_ORIENTED_CODE {
        return None;
    }
    if reader.read_bits::<u8>(8) != HDR10_PLUS_APPLICATION_IDENTIFIER {
        return None;
    }
    if reader.read_bits::<u8>(8) > LATEST_APPLICATION_VERSION {
        return None;
    }

    let window_count = reader.read_bits::<u8>(2);
    if window_count == 0 {
        return None;
    }
    reader.skip_bits(PROCESSING_WINDOW_BIT_COUNT.wrapping_mul(usize::from(window_count.wrapping_sub(1))));

    reader.skip_bits(TARGETED_SYSTEM_DISPLAY_MAXIMUM_LUMINANCE_BIT_COUNT);
    if reader.read_bit() {
        let rows = reader.read_bits::<u8>(ACTUAL_PEAK_LUMINANCE_DIMENSION_BIT_COUNT);
        let columns = reader.read_bits::<u8>(ACTUAL_PEAK_LUMINANCE_DIMENSION_BIT_COUNT);
        reader.skip_bits(
            usize::from(rows)
                .wrapping_mul(usize::from(columns))
                .wrapping_mul(ACTUAL_PEAK_LUMINANCE_BIT_COUNT),
        );
    }

    // The first window's maxscl, in units of 0.00001 of the 10000 cd/m² that the PQ curve peaks at.
    let mut maximum_component: u32 = 0;
    for _component in 0..3 {
        maximum_component = maximum_component.max(reader.read_bits::<u32>(MAXSCL_BIT_COUNT));
    }
    if reader.has_overrun() || maximum_component == 0 || maximum_component > MAXIMUM_MAXSCL {
        return None;
    }
    let maxscl_units_per_candela_per_square_metre: f32 = 10.0;
    Some(maximum_component as f32 / maxscl_units_per_candela_per_square_metre)
}

#[cfg(test)]
mod tests;
