/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The renderer owns the CICP and ICC color space descriptions it reads from C++.

mod cicp;
mod curves;
mod icc_profile;
pub(crate) mod pixels;

use crate::raster_host::{ColorSpaceKind, FfiColorSpace};
use crate::surfaces::gpu_composition::invert3;
use cicp::Transfer;
use compositor_renderer::{ColorSpace, MAX_TABLE_SAMPLES, ParametricCurve, TransferFunction};
use curves::{LEVEL, SRGB};
use icc_profile::{CodePoints, DataColorSpace, ToneCurve};
use libcompositing_rust::ipc_types::Web_Bindings_PredefinedColorSpace;
use std::sync::{Arc, Mutex, PoisonError};

const MAX_SRGB_CURVE_ERROR: f64 = 0.25 * LEVEL;

/// The difference allowed in an XYZ D50 matrix entry for a profile with the sRGB curve to count as sRGB.
const MAX_SRGB_MATRIX_DIFFERENCE: f64 = 1.0 / 1024.0;

/// Samples per parametric channel in a table record, to keep the curve smooth at 8-bit precision.
const PARAMETRIC_TABLE_SAMPLES: usize = 1024;

/// ITU-R BT.2408, section 2.2: the luminance of the reference white of HDR content in cd/m², which maps to 1.
const REFERENCE_WHITE: f64 = 203.0;

/// ITU-R BT.2100, table 5: the nominal peak luminance in cd/m² of the display that the OOTF of HLG is for, and the
/// system gamma for it.
const HLG_PEAK: f64 = 1000.0;
const HLG_SYSTEM_GAMMA: f64 = 1.2;

/// ICC.1, section 6.3.4.2: the white of the profile connection space, D50, which the gray of a gray profile maps to.
const D50: [f64; 3] = [0.9642, 1.0, 0.8249];

#[unsafe(no_mangle)]
pub extern "C" fn compositor_color_space_of_code_points(
    color_primaries: u8,
    transfer_characteristics: u8,
) -> FfiColorSpace {
    let (Some(to_xyz_d50), Some(transfer)) = (
        cicp::primaries_to_xyz_d50(color_primaries),
        cicp::transfer(transfer_characteristics),
    ) else {
        return other();
    };
    if matches!(color_primaries, 1 | 2) && transfer == Transfer::Parametric(SRGB) {
        return FfiColorSpace::default();
    }
    described(&to_xyz_d50, transfer)
}

pub(crate) fn canvas_color_space(space: Web_Bindings_PredefinedColorSpace) -> ColorSpace {
    use Web_Bindings_PredefinedColorSpace::*;
    let (primaries, transfer) = match space {
        Srgb => return ColorSpace::Srgb,
        SrgbLinear => (1, 8),
        DisplayP3 => (12, 13),
        DisplayP3Linear => (12, 8),
    };
    resolve_color_space(&compositor_color_space_of_code_points(primaries, transfer), false)
        .expect("canvas presets have RGB descriptions")
}

/// Resolves the host's description into an owned color space. None means the caller cannot draw the pixels.
pub(crate) fn resolve_color_space(space: &FfiColorSpace, allow_icc: bool) -> Option<ColorSpace> {
    let [g, a, b, c, d, e, f] = space.transfer;
    let transfer = match space.kind {
        ColorSpaceKind::Srgb => return Some(ColorSpace::Srgb),
        ColorSpaceKind::Parametric => TransferFunction::Parametric(ParametricCurve { g, a, b, c, d, e, f }),
        ColorSpaceKind::Pq => TransferFunction::Pq { white: a },
        ColorSpaceKind::Hlg => TransferFunction::Hlg {
            white: a,
            peak: b,
            system_gamma: c,
        },
        ColorSpaceKind::Icc if allow_icc => {
            if space.icc_data.is_null() || space.icc_size > isize::MAX as usize {
                return Some(ColorSpace::Srgb);
            }
            // SAFETY: The host lends the profile bytes until the receiver returns. The result owns its data.
            let bytes = unsafe { ak::slice_from_raw_parts(space.icc_data, space.icc_size) };
            return Some(resolve_icc_profile(bytes));
        }
        ColorSpaceKind::Icc | ColorSpaceKind::Other => return None,
    };
    Some(ColorSpace::Rgb {
        to_xyz_d50: space.to_xyz_d50,
        transfer,
    })
}

fn resolve_icc_profile(bytes: &[u8]) -> ColorSpace {
    if let Some(description) = cached_description(bytes) {
        return description;
    }
    let description = describe_icc_profile(bytes);
    keep_description(bytes, &description);
    description
}

fn describe_icc_profile(bytes: &[u8]) -> ColorSpace {
    let Some(profile) = icc_profile::parse(bytes) else {
        return ColorSpace::Srgb;
    };
    // Profiles of other color models, such as CMYK, are drawn as sRGB.
    let (to_xyz_d50, curves) = match profile.data_color_space {
        DataColorSpace::Rgb => (profile.colorants, profile.rgb_curves),
        DataColorSpace::Gray => (
            Some([[D50[0], 0.0, 0.0], [0.0, D50[1], 0.0], [0.0, 0.0, D50[2]]]),
            profile.gray_curve.map(|curve| [curve; 3]),
        ),
        DataColorSpace::Other => return ColorSpace::Srgb,
    };
    // The curves of PQ and HLG have no tone curve tags, so the code points tell them. ICC.1, section 10.3.
    if let Some(code_points) = profile.code_points
        && let Some(description) = described_by_code_points(code_points, to_xyz_d50)
    {
        return description;
    }
    // A profile with lookup tables alone is drawn as sRGB.
    let (Some(to_xyz_d50), Some(curves)) = (to_xyz_d50, curves) else {
        return ColorSpace::Srgb;
    };
    if invert3(&to_xyz_d50).is_none() {
        return ColorSpace::Srgb;
    }
    let shared = if curves
        .iter()
        .all(|curve| curves::max_error(&SRGB, curve) <= MAX_SRGB_CURVE_ERROR)
    {
        let srgb_matrix = to_xyz_d50
            .iter()
            .flatten()
            .zip(compositor_renderer::srgb_to_xyz_d50().iter().flatten())
            .all(|(value, srgb)| (value - srgb).abs() <= MAX_SRGB_MATRIX_DIFFERENCE);
        if srgb_matrix {
            return ColorSpace::Srgb;
        }
        Some(SRGB)
    } else {
        match curves {
            [
                ToneCurve::Parametric(red),
                ToneCurve::Parametric(green),
                ToneCurve::Parametric(blue),
            ] if red == green && green == blue => Some(red),
            _ => None,
        }
    };
    let transfer = if let Some(shared) = shared {
        let [g, a, b, c, d, e, f] = shared.map(|value| value as f32);
        TransferFunction::Parametric(ParametricCurve { g, a, b, c, d, e, f })
    } else {
        let Some(tables) = channel_tables(curves) else {
            return ColorSpace::Srgb;
        };
        TransferFunction::Table(tables)
    };
    ColorSpace::Rgb {
        to_xyz_d50: to_xyz_d50.map(|row| row.map(|value| value as f32)),
        transfer,
    }
}

/// Unspecified primaries are those of the colorant tags of the profile.
fn described_by_code_points(code_points: CodePoints, colorants: Option<[[f64; 3]; 3]>) -> Option<ColorSpace> {
    // Only RGB values without a matrix of luma and chroma, in the full range.
    if code_points.matrix_coefficients != 0 || code_points.full_range != 1 {
        return None;
    }
    let transfer = match cicp::transfer(code_points.transfer_characteristics)? {
        Transfer::Pq => TransferFunction::Pq {
            white: REFERENCE_WHITE as f32,
        },
        Transfer::Hlg => TransferFunction::Hlg {
            white: REFERENCE_WHITE as f32,
            peak: HLG_PEAK as f32,
            system_gamma: HLG_SYSTEM_GAMMA as f32,
        },
        Transfer::Parametric(_) => return None,
    };
    let to_xyz_d50 = match code_points.color_primaries {
        2 => colorants.or_else(|| cicp::primaries_to_xyz_d50(2)),
        primaries => cicp::primaries_to_xyz_d50(primaries),
    };
    Some(match to_xyz_d50 {
        Some(to_xyz_d50) if invert3(&to_xyz_d50).is_some() => ColorSpace::Rgb {
            to_xyz_d50: to_xyz_d50.map(|row| row.map(|value| value as f32)),
            transfer,
        },
        _ => ColorSpace::Srgb,
    })
}

fn channel_tables(curves: [ToneCurve<'_>; 3]) -> Option<[Arc<[f32]>; 3]> {
    let mut previous: Vec<(ToneCurve<'_>, Arc<[f32]>)> = Vec::new();
    let [red, green, blue] = curves.map(|curve| {
        if let Some((_, table)) = previous.iter().find(|(seen, _)| *seen == curve) {
            return Some(table.clone());
        }
        let samples = table_samples(curve);
        if samples.iter().any(|sample| !sample.is_finite()) {
            return None;
        }
        let table = match previous.iter().find(|(_, table)| table.as_ref() == samples.as_slice()) {
            Some((_, table)) => table.clone(),
            None => Arc::from(samples),
        };
        previous.push((curve, table.clone()));
        Some(table)
    });
    Some([red?, green?, blue?])
}

fn table_samples(curve: ToneCurve<'_>) -> Vec<f32> {
    let count = match curve {
        ToneCurve::Parametric(_) => PARAMETRIC_TABLE_SAMPLES,
        ToneCurve::Table(bytes) if bytes.len() / 2 <= MAX_TABLE_SAMPLES => {
            return bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| f32::from(u16::from_be_bytes(*pair)) / 65535.0)
                .collect();
        }
        ToneCurve::Table(_) => MAX_TABLE_SAMPLES,
    };
    (0..count)
        .map(|index| curve.value_at(index as f64 / (count - 1) as f64) as f32)
        .collect()
}

fn described(to_xyz_d50: &[[f64; 3]; 3], transfer: Transfer) -> FfiColorSpace {
    let (kind, values) = match transfer {
        Transfer::Parametric(parameters) => (ColorSpaceKind::Parametric, parameters),
        Transfer::Pq => (ColorSpaceKind::Pq, [0.0, REFERENCE_WHITE, 0.0, 0.0, 0.0, 0.0, 0.0]),
        Transfer::Hlg => (
            ColorSpaceKind::Hlg,
            [0.0, REFERENCE_WHITE, HLG_PEAK, HLG_SYSTEM_GAMMA, 0.0, 0.0, 0.0],
        ),
    };
    FfiColorSpace {
        kind,
        to_xyz_d50: to_xyz_d50.map(|row| row.map(|value| value as f32)),
        transfer: values.map(|value| value as f32),
        ..FfiColorSpace::default()
    }
}

fn other() -> FfiColorSpace {
    FfiColorSpace {
        kind: ColorSpaceKind::Other,
        ..FfiColorSpace::default()
    }
}

struct CachedDescription {
    bytes: Box<[u8]>,
    description: ColorSpace,
    size: usize,
}

const MAX_CACHED_DESCRIPTIONS: usize = 32;
const MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;

static CACHED_DESCRIPTIONS: Mutex<Vec<CachedDescription>> = Mutex::new(Vec::new());

fn cached_description(bytes: &[u8]) -> Option<ColorSpace> {
    let cache = CACHED_DESCRIPTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    cache
        .iter()
        .find(|entry| *entry.bytes == *bytes)
        .map(|entry| entry.description.clone())
}

fn keep_description(bytes: &[u8], description: &ColorSpace) {
    let mut size = bytes.len();
    if let ColorSpace::Rgb {
        transfer: TransferFunction::Table(tables),
        ..
    } = description
    {
        for (channel, table) in tables.iter().enumerate() {
            if !tables[..channel].iter().any(|previous| Arc::ptr_eq(previous, table)) {
                size = size.saturating_add(size_of_val(table.as_ref()));
            }
        }
    }
    if size > MAX_CACHED_BYTES {
        return;
    }
    let mut cache = CACHED_DESCRIPTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.iter().any(|entry| *entry.bytes == *bytes) {
        return;
    }
    while cache.len() >= MAX_CACHED_DESCRIPTIONS
        || cache.iter().map(|entry| entry.size).sum::<usize>() + size > MAX_CACHED_BYTES
    {
        cache.remove(0);
    }
    cache.push(CachedDescription {
        bytes: bytes.into(),
        description: description.clone(),
        size,
    });
}
