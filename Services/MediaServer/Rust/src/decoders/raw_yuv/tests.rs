/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libmedia_rust::color::coding_independent_code_points::{ColorPrimaries, TransferCharacteristics};

pub(crate) fn format_of_size(width: i32, height: i32) -> RawYUVFormat {
    RawYUVFormat {
        size: IntSize::new(width, height),
        bit_depth: 8,
        subsampling: Subsampling::yuv420(),
        cicp: CodingIndependentCodePoints::new(
            ColorPrimaries::BT709,
            TransferCharacteristics::BT709,
            MatrixCoefficients::BT709,
            VideoFullRangeFlag::Studio,
        ),
    }
}

#[test]
fn raw_yuv_configuration_round_trips() {
    let format = format_of_size(64, 36);
    let parsed = RawYUVFormat::from_configuration(&format.to_configuration()).unwrap();
    assert!(parsed == format);

    let mut configuration = format.to_configuration();
    assert!(RawYUVFormat::from_configuration(&configuration[..14]).is_err());
    configuration[0] = 0;
    configuration[1] = 0;
    assert!(RawYUVFormat::from_configuration(&configuration).is_err());
}

#[test]
fn raw_yuv_configuration_holds_its_fields_in_the_order_they_are_written_in() {
    let mut format = format_of_size(0x0102_0304, 0x0506_0708);
    format.bit_depth = 10;
    format.subsampling = Subsampling::new(true, false);
    assert_eq!(
        *format.to_configuration(),
        [0x04, 0x03, 0x02, 0x01, 0x08, 0x07, 0x06, 0x05, 10, 1, 0, 1, 1, 1, 0]
    );
}
