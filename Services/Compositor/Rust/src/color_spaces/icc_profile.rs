/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The reader supports the colorants and tone curves of RGB profiles, the tone curve of gray profiles, and the CICP tag.

use super::curves::gamma;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToneCurve<'a> {
    /// The parameters g, a, b, c, d, e and f of the curve of section 10.18: c * x + f below d, and (a * x + b)^g + e
    /// from d up.
    Parametric([f64; 7]),
    /// Samples at evenly spaced encoded values. ICC.1 section 10.6 interpolates linearly between two or more big-endian 16-bit values.
    Table(&'a [u8]),
}

impl ToneCurve<'_> {
    pub fn value_at(&self, x: f64) -> f64 {
        match self {
            Self::Parametric(parameters) => parametric_value(parameters, x),
            Self::Table(bytes) => {
                let count = bytes.len() / 2;
                let sample = |index: usize| {
                    bytes
                        .get(index * 2..index * 2 + 2)
                        .map_or(0.0, |pair| f64::from(u16::from_be_bytes([pair[0], pair[1]])) / 65535.0)
                };
                if count < 2 {
                    return sample(0);
                }
                let position = x.clamp(0.0, 1.0) * (count - 1) as f64;
                let index = (position as usize).min(count - 2);
                let weight = position - index as f64;
                sample(index) * (1.0 - weight) + sample(index + 1) * weight
            }
        }
    }
}

pub fn parametric_value(parameters: &[f64; 7], x: f64) -> f64 {
    let [g, a, b, c, d, e, f] = *parameters;
    if x < d {
        c * x + f
    } else {
        ak::math::pow((a * x + b).max(0.0), g) + e
    }
}

/// The code points of a cicp tag, section 10.3: ITU-T H.273 ColourPrimaries, TransferCharacteristics,
/// MatrixCoefficients and VideoFullRangeFlag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodePoints {
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub full_range: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataColorSpace {
    Rgb,
    Gray,
    Other,
}

#[derive(Clone, Debug)]
pub struct Profile<'a> {
    pub data_color_space: DataColorSpace,
    /// Rows of the map from linear RGB to XYZ D50, from the rXYZ, gXYZ and bXYZ tags, which are its columns.
    pub colorants: Option<[[f64; 3]; 3]>,
    pub rgb_curves: Option<[ToneCurve<'a>; 3]>,
    pub gray_curve: Option<ToneCurve<'a>>,
    pub code_points: Option<CodePoints>,
}

const HEADER_SIZE: usize = 128;
const TAG_ENTRY_SIZE: usize = 12;

/// A profile with a white point other than D50 is not read, as its colorants would be relative to another white.
const D50: [f64; 3] = [0.9642, 1.0, 0.8249];
const ILLUMINANT_TOLERANCE: f64 = 0.01;

/// Reads the profile, or answers None for bytes that are not a profile of version 4 or lower that this reader can
/// read.
pub fn parse(bytes: &[u8]) -> Option<Profile<'_>> {
    // Section 7.2.2: the size of the profile. Bytes after it are not part of the profile.
    let size = usize::try_from(read_u32(bytes, 0)?).ok()?;
    if size < HEADER_SIZE + 4 || size > bytes.len() {
        return None;
    }
    let bytes = bytes.get(..size)?;
    if bytes.get(36..40)? != b"acsp" {
        return None;
    }
    // Section 7.2.4: a major version above 4 is a profile of ICC.2, which this reader does not read.
    if *bytes.get(8)? > 4 {
        return None;
    }
    let data_color_space = match bytes.get(16..20)? {
        b"RGB " => DataColorSpace::Rgb,
        b"GRAY" => DataColorSpace::Gray,
        _ => DataColorSpace::Other,
    };
    for (index, expected) in D50.iter().enumerate() {
        let value = read_s15_fixed16(bytes, 68 + index * 4)?;
        if (value - expected).abs() > ILLUMINANT_TOLERANCE {
            return None;
        }
    }

    let tag_count = usize::try_from(read_u32(bytes, HEADER_SIZE)?).ok()?;
    if tag_count > (size - HEADER_SIZE - 4) / TAG_ENTRY_SIZE {
        return None;
    }
    let mut tags: Vec<(&[u8], &[u8])> = Vec::with_capacity(tag_count);
    for index in 0..tag_count {
        let entry = HEADER_SIZE + 4 + index * TAG_ENTRY_SIZE;
        let signature = bytes.get(entry..entry + 4)?;
        let offset = usize::try_from(read_u32(bytes, entry + 4)?).ok()?;
        let length = usize::try_from(read_u32(bytes, entry + 8)?).ok()?;
        let data = bytes.get(offset..offset.checked_add(length)?)?;
        tags.push((signature, data));
    }
    // Section 7.3.1: no two tags have the same signature. Where some do, the first counts.
    let tag = |signature: &[u8; 4]| {
        tags.iter()
            .find(|(tag_signature, _)| *tag_signature == signature)
            .map(|(_, data)| *data)
    };

    let colorants = match (tag(b"rXYZ"), tag(b"gXYZ"), tag(b"bXYZ")) {
        (Some(red), Some(green), Some(blue)) => {
            let columns = [read_xyz(red)?, read_xyz(green)?, read_xyz(blue)?];
            Some(std::array::from_fn(|row| {
                std::array::from_fn(|column| columns[column][row])
            }))
        }
        _ => None,
    };
    let rgb_curves = match (tag(b"rTRC"), tag(b"gTRC"), tag(b"bTRC")) {
        (Some(red), Some(green), Some(blue)) => Some([read_curve(red)?, read_curve(green)?, read_curve(blue)?]),
        _ => None,
    };
    let gray_curve = match tag(b"kTRC") {
        Some(data) => Some(read_curve(data)?),
        None => None,
    };
    let code_points = match tag(b"cicp") {
        Some(data) => Some(read_code_points(data)?),
        None => None,
    };
    Some(Profile {
        data_color_space,
        colorants,
        rgb_curves,
        gray_curve,
        code_points,
    })
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let quad = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]))
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let pair = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes([pair[0], pair[1]]))
}

/// Section 4.6: a signed number with 16 fractional bits.
fn read_s15_fixed16(bytes: &[u8], offset: usize) -> Option<f64> {
    Some(f64::from(read_u32(bytes, offset)?.cast_signed()) / 65536.0)
}

/// Section 10.31: an XYZType with one XYZ number.
fn read_xyz(data: &[u8]) -> Option<[f64; 3]> {
    if data.get(0..4)? != b"XYZ " {
        return None;
    }
    Some([
        read_s15_fixed16(data, 8)?,
        read_s15_fixed16(data, 12)?,
        read_s15_fixed16(data, 16)?,
    ])
}

/// Section 10.6 (curveType) and section 10.18 (parametricCurveType).
fn read_curve(data: &[u8]) -> Option<ToneCurve<'_>> {
    match data.get(0..4)? {
        b"curv" => {
            let count = usize::try_from(read_u32(data, 8)?).ok()?;
            let samples = data.get(12..12usize.checked_add(count.checked_mul(2)?)?)?;
            match count {
                0 => Some(ToneCurve::Parametric(gamma(1.0))),
                // A power law, with the exponent as an unsigned number with 8 fractional bits.
                1 => {
                    let exponent = f64::from(read_u16(samples, 0)?) / 256.0;
                    (exponent > 0.0).then(|| ToneCurve::Parametric(gamma(exponent)))
                }
                _ => {
                    let first = read_u16(samples, 0)?;
                    let last = read_u16(samples, samples.len() - 2)?;
                    (last > first).then_some(ToneCurve::Table(samples))
                }
            }
        }
        b"para" => {
            let function_type = read_u16(data, 8)?;
            let count = match function_type {
                0 => 1,
                1 => 3,
                2 => 4,
                3 => 5,
                4 => 7,
                _ => return None,
            };
            let mut values = [0.0; 7];
            for (index, value) in values.iter_mut().take(count).enumerate() {
                *value = read_s15_fixed16(data, 12 + index * 4)?;
            }
            let parameters = match function_type {
                0 => gamma(values[0]),
                1 => {
                    let [g, a, b, ..] = values;
                    [g, a, b, 0.0, -b / a, 0.0, 0.0]
                }
                2 => {
                    let [g, a, b, c, ..] = values;
                    [g, a, b, 0.0, -b / a, c, c]
                }
                3 => {
                    let [g, a, b, c, d, ..] = values;
                    [g, a, b, c, d, 0.0, 0.0]
                }
                _ => values,
            };
            // A curve that decreases, or that is not finite, is not read.
            let [g, a, _, c, d, ..] = parameters;
            let usable = g > 0.0 && a > 0.0 && c >= 0.0 && parameters.iter().all(|value| value.is_finite());
            (usable && d.is_finite()).then_some(ToneCurve::Parametric(parameters))
        }
        _ => None,
    }
}

/// Section 10.3: cicpType.
fn read_code_points(data: &[u8]) -> Option<CodePoints> {
    if data.get(0..4)? != b"cicp" {
        return None;
    }
    let values = data.get(8..12)?;
    Some(CodePoints {
        color_primaries: values[0],
        transfer_characteristics: values[1],
        matrix_coefficients: values[2],
        full_range: values[3],
    })
}
