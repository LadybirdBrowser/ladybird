/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A color space follows the matrix and tone curve model of ICC.1. The curve gives linear light, and the matrix changes the primaries.

use crate::geometry::{Matrix3, apply, invert, multiply};
use ak::math::pow;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ColorSpace {
    #[default]
    Srgb,
    Rgb {
        /// Rows of the map from linear light to CIE XYZ with the D50 white point of ICC.1 (X 0.9642, Y 1, Z 0.8249).
        to_xyz_d50: [[f32; 3]; 3],
        transfer: TransferFunction,
    },
}

/// How an encoded channel maps to linear light. In linear light, 1 is the white of SDR content.
#[derive(Clone, Debug, PartialEq)]
pub enum TransferFunction {
    /// The parametric curve of ICC.1, section 10.18, with all seven parameters. It applies to the magnitude of the value and keeps its sign.
    Parametric(ParametricCurve),
    /// SMPTE ST 2084 (PQ): linear = EOTF(x) * 10000 / white, where `white` is the luminance in cd/m^2 that maps to 1.
    Pq { white: f32 },
    /// The inverse OETF of HLG, then the OOTF with system gamma for `peak` cd/m^2, scaled so that `white` cd/m^2 maps to 1.
    Hlg { white: f32, peak: f32, system_gamma: f32 },
    /// Values between samples are interpolated linearly. Encoded values outside of 0 to 1 count as 0 or 1.
    Table([Arc<[f32]>; 3]),
}

pub const MAX_TABLE_SAMPLES: usize = 4096;

/// The parametric curve of ICC.1, section 10.18: linear = c * x + f for x < d, and (a * x + b)^g + e otherwise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParametricCurve {
    pub g: f32,
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl ParametricCurve {
    pub const SRGB: Self = Self {
        g: 2.4,
        a: 1.0 / 1.055,
        b: 0.055 / 1.055,
        c: 1.0 / 12.92,
        d: 0.04045,
        e: 0.0,
        f: 0.0,
    };

    pub const fn gamma(gamma: f32) -> Self {
        Self {
            g: gamma,
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: 0.0,
            f: 0.0,
        }
    }

    fn values(&self) -> [f32; 7] {
        [self.g, self.a, self.b, self.c, self.d, self.e, self.f]
    }

    /// None if the curve cannot be inverted: a power part with a or g not above 0, or a linear part with c not above 0.
    pub(crate) fn inverse(&self) -> Option<Self> {
        let [g, a, b, c, d, e, f] = self.values().map(f64::from);
        if !(g > 0.0 && a > 0.0) || (d > 0.0 && c <= 0.0) {
            return None;
        }
        let a_inverse = pow(a, -g);
        let (linear_c, linear_f) = if d > 0.0 { (1.0 / c, -f / c) } else { (0.0, 0.0) };
        let inverse = [
            1.0 / g,
            a_inverse,
            -e * a_inverse,
            linear_c,
            c * d + f,
            -b / a,
            linear_f,
        ]
        .map(|value| value as f32);
        inverse.iter().all(|value| value.is_finite()).then(|| {
            let [g, a, b, c, d, e, f] = inverse;
            Self { g, a, b, c, d, e, f }
        })
    }
}

// The kinds of transfer functions in the data of a conversion. source_color.wgsl has the same values.
const PARAMETRIC: f32 = 0.0;
const PQ: f32 = 1.0;
const HLG: f32 = 2.0;
const TABLE: f32 = 3.0;

pub(crate) const CONVERSION_TEXELS: usize = 6;

/// The header and two transfer texels come before the three matrix rows. In source_color.wgsl, table offsets are
/// relative to the header.
pub(crate) fn conversion_texels(
    to_xyz_d50: &[[f32; 3]; 3],
    transfer: &TransferFunction,
    destination_to_xyz_d50: &Matrix3,
) -> Option<Vec<[f32; 4]>> {
    let source = to_xyz_d50.map(|row| row.map(f64::from));
    if !source.iter().flatten().all(|value| value.is_finite()) || invert(&source).is_none() {
        return None;
    }
    let to_destination = multiply(&invert(destination_to_xyz_d50)?, &source);
    let mut texels = Vec::with_capacity(CONVERSION_TEXELS);
    match transfer {
        TransferFunction::Parametric(curve) => {
            let [g, a, b, c, d, e, f] = curve.values();
            texels.push([PARAMETRIC, 0.0, 0.0, 0.0]);
            texels.push([g, a, b, c]);
            texels.push([d, e, f, 0.0]);
        }
        TransferFunction::Pq { white } => {
            texels.push([PQ, 0.0, 0.0, 0.0]);
            texels.push([10000.0 / white, 0.0, 0.0, 0.0]);
            texels.push([0.0; 4]);
        }
        TransferFunction::Hlg {
            white,
            peak,
            system_gamma,
        } => {
            // In the primaries of the source, the weights are the row of Y times the map to BT.2020.
            let to_rec2020 = multiply(&invert(&rec2020_to_xyz_d50())?, &source);
            let weights = [0.2627, 0.6780, 0.0593];
            let source_weights: [f64; 3] =
                std::array::from_fn(|column| (0..3).map(|row| weights[row] * to_rec2020[row][column]).sum());
            texels.push([HLG, 0.0, 0.0, 0.0]);
            texels.push([peak / white, system_gamma - 1.0, 0.0, 0.0]);
            texels.push([
                source_weights[0] as f32,
                source_weights[1] as f32,
                source_weights[2] as f32,
                0.0,
            ]);
        }
        TransferFunction::Table(_) => {
            texels.push([TABLE, 0.0, 0.0, 0.0]);
            texels.push([0.0; 4]);
            texels.push([0.0; 4]);
        }
    }
    texels.extend(to_destination.map(|row| [row[0] as f32, row[1] as f32, row[2] as f32, 0.0]));
    if let TransferFunction::Table(tables) = transfer {
        for (channel, samples) in tables.iter().enumerate() {
            if !(2..=MAX_TABLE_SAMPLES).contains(&samples.len()) {
                return None;
            }
            texels[2][channel] = samples.len() as f32;
            if let Some(previous) = tables[..channel]
                .iter()
                .position(|table| Arc::ptr_eq(table, samples) || table == samples)
            {
                texels[1][channel] = texels[1][previous];
                continue;
            }
            texels[1][channel] = texels.len() as f32;
            texels.extend(
                samples
                    .chunks(4)
                    .map(|chunk| std::array::from_fn(|i| chunk.get(i).copied().unwrap_or(0.0))),
            );
        }
    }
    texels.iter().flatten().all(|value| value.is_finite()).then_some(texels)
}

pub(crate) fn conversion_to_srgb(color_space: &ColorSpace) -> Result<Option<Vec<[f32; 4]>>, InvalidColorSpace> {
    match color_space {
        ColorSpace::Srgb => Ok(None),
        ColorSpace::Rgb { to_xyz_d50, transfer } => conversion_texels(to_xyz_d50, transfer, &srgb_to_xyz_d50())
            .map(Some)
            .ok_or(InvalidColorSpace),
    }
}

// The second header value applies force dark. The third skips color space conversion.
pub(crate) fn force_dark_conversion(conversion: Option<&[[f32; 4]]>) -> Box<[[f32; 4]]> {
    let Some(conversion) = conversion else {
        return Box::new([[0.0, 1.0, 1.0, 0.0]]);
    };
    let mut conversion = conversion.to_vec();
    if conversion.len() > 1 {
        conversion[0][1] = 1.0;
    }
    conversion.into_boxed_slice()
}

/// The value in the fourth place of the header of the data of a conversion whose draws leave the converted color in
/// linear light, see images_converted.wgsl.
const LINEAR_DESTINATION: f32 = 1.0;

/// The data of a conversion to sRGB, `conversion`, or of texels in sRGB where it is None, for draws that leave the
/// converted color in linear light in the primaries whose map to XYZ D50 is `destination_to_xyz_d50`, as a target in a
/// color space with a linear transfer function holds it. None for data without a matrix, or a map that cannot be
/// inverted.
pub(crate) fn conversion_to_linear(
    conversion: Option<&[[f32; 4]]>,
    destination_to_xyz_d50: &Matrix3,
) -> Option<Vec<[f32; 4]>> {
    let srgb = srgb_to_xyz_d50();
    let mut texels = match conversion {
        Some(texels) if texels.len() >= CONVERSION_TEXELS => texels.to_vec(),
        Some(_) => return None,
        None => conversion_texels(
            &srgb.map(|row| row.map(|value| value as f32)),
            &TransferFunction::Parametric(ParametricCurve::SRGB),
            &srgb,
        )?,
    };
    let rows: Matrix3 = std::array::from_fn(|row| std::array::from_fn(|column| f64::from(texels[3 + row][column])));
    let to_destination = multiply(&multiply(&invert(destination_to_xyz_d50)?, &srgb), &rows);
    for (row, values) in to_destination.iter().enumerate() {
        texels[3 + row] = [values[0] as f32, values[1] as f32, values[2] as f32, 0.0];
    }
    texels[0][3] = LINEAR_DESTINATION;
    texels.iter().flatten().all(|value| value.is_finite()).then_some(texels)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct InvalidColorSpace;

/// The CIE 1931 chromaticities of the primaries red, green and blue and of the white point.
pub type Chromaticities = [[f64; 2]; 4];

/// IEC 61966-2-1, table 1: the primaries of ITU-R BT.709 and the D65 white point.
const SRGB_CHROMATICITIES: Chromaticities = [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06], [0.3127, 0.3290]];

/// ITU-R BT.2020, table 3, with the D65 white point.
const REC2020_CHROMATICITIES: Chromaticities = [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046], [0.3127, 0.3290]];

/// ICC.1, section 6.3.4.2: the white point of the profile connection space, D50.
const D50_XYZ: [f64; 3] = [0.9642, 1.0, 0.8249];

/// The linearized Bradford matrix of ICC.1, annex E.3, from XYZ to cone responses.
const BRADFORD: Matrix3 = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];

pub fn srgb_to_xyz_d50() -> [[f64; 3]; 3] {
    to_xyz_d50_of(&SRGB_CHROMATICITIES)
}

pub(crate) fn rec2020_to_xyz_d50() -> Matrix3 {
    to_xyz_d50_of(&REC2020_CHROMATICITIES)
}

/// The map from linear RGB with the chromaticities to XYZ D50: the primaries are scaled so that RGB (1, 1, 1) is the
/// white point (SMPTE RP 177, section 3.3), and the result is adapted to D50 with the Bradford transform (ICC.1,
/// annex E.3).
pub fn to_xyz_d50_of(chromaticities: &Chromaticities) -> [[f64; 3]; 3] {
    let xyz_of = |[x, y]: [f64; 2]| [x / y, 1.0, (1.0 - x - y) / y];
    let primaries = [0, 1, 2].map(|i| xyz_of(chromaticities[i]));
    let white = xyz_of(chromaticities[3]);
    let columns = transpose(&primaries);
    let scale = invert(&columns).map_or([1.0; 3], |inverse| apply(&inverse, white));
    let to_xyz = columns.map(|row| std::array::from_fn(|column| row[column] * scale[column]));
    let cone_source = apply(&BRADFORD, white);
    let cone_destination = apply(&BRADFORD, D50_XYZ);
    let gain: [[f64; 3]; 3] = std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            if row == column {
                cone_destination[row] / cone_source[row]
            } else {
                0.0
            }
        })
    });
    let adaptation = invert(&BRADFORD).map_or(gain, |inverse| multiply(&inverse, &multiply(&gain, &BRADFORD)));
    multiply(&adaptation, &to_xyz)
}

fn transpose(m: &Matrix3) -> Matrix3 {
    std::array::from_fn(|row| std::array::from_fn(|column| m[column][row]))
}
