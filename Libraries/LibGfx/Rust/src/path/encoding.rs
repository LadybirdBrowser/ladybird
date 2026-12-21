/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The byte form in which paths cross process boundaries and live in display lists.
//!
//! All values are little-endian: a u8 version, a u8 fill rule, two zero bytes, then the u32 counts of
//! verbs, points and conic weights, then the verbs as u8, zeros up to a multiple of four bytes, the
//! points as pairs of f32, and the conic weights as f32. A path without geometry is written as an
//! empty path.

use liballocator::Vector;

use super::geometry::{PathGeometry, PathVerb};
use crate::geometry::FloatPoint;
use crate::paint_enums::WindingRule;

const VERSION: u8 = 1;
const HEADER_SIZE: usize = 16;

fn padded_to_four(size: usize) -> usize {
    size.div_ceil(4) * 4
}

pub fn encode(geometry: &PathGeometry) -> Vec<u8> {
    let mut bytes = Vec::new();
    encode_into(geometry, &mut bytes);
    bytes
}

/// Appends the bytes of the path to `bytes`, as `encode()` gives them.
pub fn encode_into(geometry: &PathGeometry, bytes: &mut Vec<u8>) {
    let empty = PathGeometry::new();
    let geometry = if geometry.has_geometry() { geometry } else { &empty };
    encode_contours_into(
        geometry.fill_rule(),
        geometry.verbs(),
        geometry.points(),
        geometry.conic_weights(),
        bytes,
    );
}

pub(super) fn encode_contours_into(
    fill_rule: WindingRule,
    verbs: &[PathVerb],
    points: &[FloatPoint],
    conic_weights: &[f32],
    bytes: &mut Vec<u8>,
) {
    let verbs_end = HEADER_SIZE + padded_to_four(verbs.len());
    let points_end = verbs_end + points.len() * 8;
    let start = bytes.len();
    // NB: The zeros that this fills the bytes with are the padding after the verbs.
    bytes.resize(start + points_end + conic_weights.len() * 4, 0);
    let bytes = &mut bytes[start..];

    bytes[..4].copy_from_slice(&[VERSION, fill_rule as u8, 0, 0]);
    let (counts, _) = bytes[4..HEADER_SIZE].as_chunks_mut::<4>();
    for (out, count) in counts.iter_mut().zip([verbs.len(), points.len(), conic_weights.len()]) {
        *out = (count as u32).to_le_bytes();
    }
    for (out, verb) in bytes[HEADER_SIZE..].iter_mut().zip(verbs) {
        *out = *verb as u8;
    }
    let (point_bytes, _) = bytes[verbs_end..points_end].as_chunks_mut::<8>();
    for (out, point) in point_bytes.iter_mut().zip(points) {
        out[..4].copy_from_slice(&point.x.to_le_bytes());
        out[4..].copy_from_slice(&point.y.to_le_bytes());
    }
    let (weight_bytes, _) = bytes[points_end..].as_chunks_mut::<4>();
    for (out, weight) in weight_bytes.iter_mut().zip(conic_weights) {
        *out = weight.to_le_bytes();
    }
}

/// The path that the bytes describe, or None if they do not describe one: if the sizes do not match
/// the counts, if a contour does not start with a move, if the verbs need other numbers of points or
/// weights than there are, or if a point or weight is not finite or a weight is not positive.
pub fn decode(bytes: &[u8]) -> Option<PathGeometry> {
    let header = bytes.get(..HEADER_SIZE)?;
    if header[0] != VERSION || header[2] != 0 || header[3] != 0 {
        return None;
    }
    let fill_rule = match header[1] {
        0 => WindingRule::Nonzero,
        1 => WindingRule::EvenOdd,
        _ => return None,
    };
    let read_count =
        |offset: usize| u32::from_le_bytes(header[offset..offset + 4].try_into().expect("four bytes")) as usize;
    let (verb_count, point_count, conic_weight_count) = (read_count(4), read_count(8), read_count(12));

    let verbs_end = HEADER_SIZE.checked_add(padded_to_four(verb_count))?;
    let points_end = verbs_end.checked_add(point_count.checked_mul(8)?)?;
    let weights_end = points_end.checked_add(conic_weight_count.checked_mul(4)?)?;
    if bytes.len() != weights_end {
        return None;
    }

    let mut verbs = Vector::with_capacity(verb_count);
    let mut needed_points = 0usize;
    let mut needed_conic_weights = 0usize;
    for &byte in &bytes[HEADER_SIZE..HEADER_SIZE + verb_count] {
        let verb = PathVerb::from_u8(byte)?;
        let starts_contour = matches!(verbs.last(), None | Some(PathVerb::Close));
        if starts_contour && verb != PathVerb::Move {
            return None;
        }
        needed_points += verb.stored_point_count();
        if verb == PathVerb::Conic {
            needed_conic_weights += 1;
        }
        verbs.push(verb);
    }
    if bytes[HEADER_SIZE + verb_count..verbs_end].iter().any(|byte| *byte != 0) {
        return None;
    }
    if needed_points != point_count || needed_conic_weights != conic_weight_count {
        return None;
    }

    let read_f32 = |offset: usize| f32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("four bytes"));
    let points: Vector<FloatPoint> = (0..point_count)
        .map(|index| {
            let offset = verbs_end + index * 8;
            FloatPoint {
                x: read_f32(offset),
                y: read_f32(offset + 4),
            }
        })
        .collect();
    let conic_weights: Vector<f32> = (0..conic_weight_count)
        .map(|index| read_f32(points_end + index * 4))
        .collect();
    if !points.iter().all(|point| point.x.is_finite() && point.y.is_finite())
        || !conic_weights.iter().all(|weight| weight.is_finite() && *weight > 0.0)
    {
        return None;
    }
    Some(PathGeometry::from_checked_contours(
        verbs,
        points,
        conic_weights,
        fill_rule,
    ))
}
