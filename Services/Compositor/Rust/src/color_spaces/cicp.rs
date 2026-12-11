/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The primaries of table 2 and the transfer characteristics of table 3 of ITU-T H.273.

use super::curves::{SRGB, gamma};
use compositor_renderer::{Chromaticities, to_xyz_d50_of};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transfer {
    /// The parameters g, a, b, c, d, e and f of the curve of ICC.1, section 10.18.
    Parametric([f64; 7]),
    Pq,
    Hlg,
}

const D65: [f64; 2] = [0.3127, 0.3290];
const ILLUMINANT_C: [f64; 2] = [0.310, 0.316];

fn chromaticities(color_primaries: u8) -> Option<Chromaticities> {
    Some(match color_primaries {
        // ITU-R BT.709. An unspecified value is taken as BT.709.
        1 | 2 => [[0.640, 0.330], [0.300, 0.600], [0.150, 0.060], D65],
        // ITU-R BT.470 System M.
        4 => [[0.67, 0.33], [0.21, 0.71], [0.14, 0.08], ILLUMINANT_C],
        // ITU-R BT.470 System B, G.
        5 => [[0.64, 0.33], [0.29, 0.60], [0.15, 0.06], D65],
        // ITU-R BT.601 (525 lines) and SMPTE ST 240.
        6 | 7 => [[0.630, 0.340], [0.310, 0.595], [0.155, 0.070], D65],
        8 => [[0.681, 0.319], [0.243, 0.692], [0.145, 0.049], ILLUMINANT_C],
        // ITU-R BT.2020.
        9 => [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046], D65],
        // SMPTE RP 431-2 (DCI-P3).
        11 => [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060], [0.314, 0.351]],
        // SMPTE EG 432-1 (Display P3).
        12 => [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060], D65],
        // EBU Tech. 3213-E.
        22 => [[0.630, 0.340], [0.295, 0.605], [0.155, 0.077], D65],
        _ => return None,
    })
}

pub fn primaries_to_xyz_d50(color_primaries: u8) -> Option<[[f64; 3]; 3]> {
    // SMPTE ST 428-1: the values are CIE XYZ, which are taken as they are.
    if color_primaries == 10 {
        return Some([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    }
    chromaticities(color_primaries).map(|chromaticities| to_xyz_d50_of(&chromaticities))
}

pub fn transfer(transfer_characteristics: u8) -> Option<Transfer> {
    Some(match transfer_characteristics {
        // The supported SDR broadcasts are made to look right on displays of sRGB, so they draw as sRGB.
        1 | 2 | 6 | 13..=15 => Transfer::Parametric(SRGB),
        // ITU-R BT.470 System M and System B, G: the assumed gamma of the display.
        4 => Transfer::Parametric(gamma(2.2)),
        5 => Transfer::Parametric(gamma(2.8)),
        7 => Transfer::Parametric([1.0 / 0.45, 1.0 / 1.1115, 0.1115 / 1.1115, 0.25, 4.0 * 0.0228, 0.0, 0.0]),
        8 => Transfer::Parametric(gamma(1.0)),
        // IEC 61966-2-4 encodes with the curve of BT.709, extended to negative values. It is decoded with the EOTF of
        // ITU-R BT.1886 for a black of 0, L = V^2.4, which keeps the sign.
        11 => Transfer::Parametric(gamma(2.4)),
        16 => Transfer::Pq,
        17 => Transfer::Parametric([2.6, ak::math::pow(52.37 / 48.0, 1.0 / 2.6), 0.0, 0.0, 0.0, 0.0, 0.0]),
        18 => Transfer::Hlg,
        _ => return None,
    })
}
