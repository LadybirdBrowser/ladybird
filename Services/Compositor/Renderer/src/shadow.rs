/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::atlas::{Atlas, AtlasFormat};
use crate::blur::{self, KernelRef, KernelTable};
use crate::coverage::Coverage;
use crate::draw::{IntRect, MaskPlacement, Rect, RoundedRect, Shadow, ShadowClip, ShadowShape, Transform};
use crate::geometry::{Edges, apply, edges_of, intersect, outset, to_int_rect, union};
use crate::instance::{LocalOrigin, Projection, clamped_radii};
use crate::shadow_cache::{CacheKey, SCRATCH_SIDE, ShadowCache};
use ak::math::hypot;
use std::hash::Hasher;

const SMALL_REGION_TEXELS: i64 = 256 * 256;

// Clip kinds in primitives.wgsl.
const CLIP_INSIDE_ROUNDED_RECT: u32 = 1;
const CLIP_OUTSIDE_ROUNDED_RECT: u32 = 2;
const CLIP_INSIDE_COVERAGE: u32 = 3;
const CLIP_OUTSIDE_COVERAGE: u32 = 4;

/// A rect and the radii that `clamped_radii()` gives for it.
pub(crate) type ClampedRoundedRect = (Rect, Option<([f32; 4], [f32; 4])>);

pub const MAX_SHADOW_REGION_TEXELS: u64 = 8 << 20;
const MAX_SHADOW_STAGING_SIDE: u32 = 2048;

/// What a job draws into its region.
#[derive(Clone, Copy, Debug)]
pub(crate) enum JobShape<'a> {
    /// A rounded rect, with radii that `clamped_radii()` gave, under a transform to target pixels.
    RoundedRect {
        rect: Rect,
        radii: Option<([f32; 4], [f32; 4])>,
        transform: Transform,
    },
    Coverage(&'a Coverage),
    Masks {
        atlas: &'a Atlas,
        masks: &'a [MaskPlacement],
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ShadowJob<'a> {
    pub(crate) shape: JobShape<'a>,
    /// The region in target pixels.
    pub(crate) region: IntRect,
    /// Rounded rects are drawn at the level of the blur. Coverage and masks are drawn at full resolution before downsampling.
    pub(crate) scale: u32,
    pub(crate) kernel: Option<KernelRef>,
    /// True if the draws of the shape can reach past the region, so that they need a scissor rect.
    pub(crate) needs_scissor: bool,
}

impl ShadowJob<'_> {
    pub(crate) fn alpha_bytes(&self) -> usize {
        self.alpha_bytes_in(self.region)
    }

    fn alpha_bytes_in(&self, region: IntRect) -> usize {
        let region = edges_of(region);
        match self.shape {
            JobShape::Coverage(coverage) => coverage.alpha_bytes(|rect| intersect(edges_of(rect), region).is_some()),
            JobShape::Masks { atlas, masks } => masks
                .iter()
                .filter(|mask| mask_in_region(mask, region) && atlas.texture_for(mask.location).is_some())
                .map(|mask| mask.location.rect.width as usize * 4 * (mask.location.rect.height as usize).div_ceil(4))
                .sum(),
            _ => 0,
        }
    }

    pub(crate) fn level_size(&self) -> (u32, u32) {
        (
            (self.region.width as u32).div_ceil(self.scale),
            (self.region.height as u32).div_ceil(self.scale),
        )
    }

    fn fits_region(&self, side: u32) -> bool {
        let (width, height) = self.level_size();
        width <= side
            && height <= side
            && (!self.needs_staging() || (self.region.width as u32 <= side && self.region.height as u32 <= side))
    }

    pub(crate) fn needs_staging(&self) -> bool {
        self.scale > 1 && matches!(self.shape, JobShape::Coverage(_) | JobShape::Masks { .. })
    }

    fn chunk_side(&self, side: u32) -> Option<u32> {
        if side < self.scale || !self.needs_staging() {
            return None;
        }
        let (width, height) = (self.region.width as u32, self.region.height as u32);
        let area = u64::from(width) * u64::from(height);
        let limit = u64::from(MAX_SHADOW_STAGING_SIDE).pow(2);
        (width.max(height) > side || area > limit)
            .then_some((side.min(MAX_SHADOW_STAGING_SIDE) / self.scale * self.scale).max(self.scale))
    }

    fn staging_size(&self, side: u32) -> Option<(u32, u32)> {
        let step = self.chunk_side(side).unwrap_or(side);
        self.needs_staging().then_some((
            (self.region.width as u32).min(step),
            (self.region.height as u32).min(step),
        ))
    }

    pub(crate) fn chunks(&self, side: u32) -> Option<impl Iterator<Item = (IntRect, (i32, i32))> + use<>> {
        let step = self.chunk_side(side)? as i32;
        let scale = self.scale as i32;
        let region = self.region;
        Some((0..region.height).step_by(step as usize).flat_map(move |y| {
            (0..region.width).step_by(step as usize).map(move |x| {
                let chunk = IntRect::new(
                    region.x + x,
                    region.y + y,
                    step.min(region.width - x),
                    step.min(region.height - y),
                );
                (chunk, (x / scale, y / scale))
            })
        }))
    }

    pub(crate) fn cache_alpha_bytes(&self, side: u32) -> usize {
        self.chunks(side).map_or_else(
            || self.alpha_bytes(),
            |chunks| chunks.map(|(region, _)| self.alpha_bytes_in(region)).sum(),
        )
    }

    fn fits_cache(&self, side: u32) -> bool {
        let (width, height) = self.level_size();
        self.fits_region(side) || (width.max(height) <= side && self.chunks(side).is_some())
    }
}

pub(crate) fn mask_in_region(mask: &MaskPlacement, region: Edges) -> bool {
    let rect = mask.location.rect;
    intersect(edges_of(IntRect::new(mask.x, mask.y, rect.width, rect.height)), region).is_some()
}

struct Dropped;

/// The touched pixels include a pixel around them for antialiasing and are cut to `limit`. A corner behind the viewer gives all of `limit`.
pub(crate) fn device_bounds(rect: Rect, transform: &Transform, limit: Edges) -> Option<Edges> {
    bounds_with_margin(rect, transform, limit, 1)
}

pub(crate) fn pixel_bounds(rect: Rect, transform: &Transform, limit: Edges) -> Option<Edges> {
    bounds_with_margin(rect, transform, limit, 0)
}

fn bounds_with_margin(rect: Rect, transform: &Transform, limit: Edges, margin: i64) -> Option<Edges> {
    if rect.is_empty_or_invalid() {
        return None;
    }
    let m = transform.elements.map(|row| row.map(f64::from));
    let [left, top, right, bottom] = rect.edges().map(f64::from);
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
    let weights = corners.map(|(x, y)| m[3][0] * x + m[3][1] * y + m[3][3]);
    if !weights.iter().all(|w| w.is_finite()) || weights.iter().all(|&w| w <= 0.0) {
        return None;
    }
    if weights.iter().any(|&w| w <= 1e-9) {
        return Some(limit);
    }
    for ((x, y), w) in corners.into_iter().zip(weights) {
        let target_x = (m[0][0] * x + m[0][1] * y + m[0][3]) / w;
        let target_y = (m[1][0] * x + m[1][1] * y + m[1][3]) / w;
        bounds = [
            bounds[0].min(target_x),
            bounds[1].min(target_y),
            bounds[2].max(target_x),
            bounds[3].max(target_y),
        ];
    }
    if !bounds.iter().all(|value| value.is_finite()) {
        return None;
    }
    let clamp = |value: f64| value.clamp(limit[0].min(limit[1]) as f64 - 1e9, limit[2].max(limit[3]) as f64 + 1e9);
    let edges = [
        clamp(bounds[0]).floor() as i64 - margin,
        clamp(bounds[1]).floor() as i64 - margin,
        clamp(bounds[2]).ceil() as i64 + margin,
        clamp(bounds[3]).ceil() as i64 + margin,
    ];
    Some(edges)
}

/// The sigma applied in target pixels, or zero when no blur is applied. Under perspective, the scale is at `middle`
/// in local space.
pub fn effective_shadow_sigma(transform: &Transform, sigma: f32, middle: (f64, f64)) -> f64 {
    blur::applied_sigma(shadow_sigma_in_pixels(transform, sigma, middle))
}

pub fn shadow_sigma_in_pixels(transform: &Transform, sigma: f32, middle: (f64, f64)) -> f64 {
    let (unit_x, unit_y) = unit_lengths(transform, middle);
    f64::from(sigma) * (unit_x * unit_y).sqrt()
}

/// The lengths in target pixels that the transform gives to the local x and y units: at the origin, or at `middle` under
/// a transform with perspective.
fn unit_lengths(transform: &Transform, middle: (f64, f64)) -> (f64, f64) {
    let has_perspective = transform.elements[3][0] != 0.0 || transform.elements[3][1] != 0.0;
    let [a, b, c, d] = jacobian(transform, if has_perspective { middle } else { (0.0, 0.0) });
    (hypot(a, c), hypot(b, d))
}

/// The Jacobian of the target position with respect to the local position at a local point, as the rows (a, b) and
/// (c, d).
fn jacobian(transform: &Transform, (x, y): (f64, f64)) -> [f64; 4] {
    let m = transform.elements.map(|row| row.map(f64::from));
    let w = m[3][0] * x + m[3][1] * y + m[3][3];
    let target_x = m[0][0] * x + m[0][1] * y + m[0][3];
    let target_y = m[1][0] * x + m[1][1] * y + m[1][3];
    let w2 = w * w;
    [
        (m[0][0] * w - target_x * m[3][0]) / w2,
        (m[0][1] * w - target_x * m[3][1]) / w2,
        (m[1][0] * w - target_y * m[3][0]) / w2,
        (m[1][1] * w - target_y * m[3][1]) / w2,
    ]
}

/// How far in local units along each axis a distance in target pixels reaches, using the largest inverse gradient along that axis.
fn local_reach(transform: &Transform, edges: [f64; 4], distance: f64) -> Option<(f64, f64)> {
    let m = &transform.elements;
    let gradients = |x: f64, y: f64| {
        let w = f64::from(m[3][0]) * x + f64::from(m[3][1]) * y + f64::from(m[3][3]);
        let [a, b, c, d] = jacobian(transform, (x, y));
        let determinant = (a * d - b * c).abs();
        (w > 0.0).then(|| (hypot(b, d) / determinant, hypot(a, c) / determinant))
    };
    let middle = (0.5 * (edges[0] + edges[2]), 0.5 * (edges[1] + edges[3]));
    let (mut longest_x, mut longest_y) = gradients(middle.0, middle.1)?;
    if transform.elements[3][0] != 0.0 || transform.elements[3][1] != 0.0 {
        let (grow_x, grow_y) = (2.0 * distance * longest_x, 2.0 * distance * longest_y);
        let grown = [
            edges[0] - grow_x,
            edges[1] - grow_y,
            edges[2] + grow_x,
            edges[3] + grow_y,
        ];
        for rect in [edges, grown] {
            for (x, y) in [
                (rect[0], rect[1]),
                (rect[2], rect[1]),
                (rect[2], rect[3]),
                (rect[0], rect[3]),
            ] {
                if let Some((gradient_x, gradient_y)) = gradients(x, y) {
                    longest_x = longest_x.max(gradient_x);
                    longest_y = longest_y.max(gradient_y);
                }
            }
        }
    }
    let reach = (distance * longest_x, distance * longest_y);
    (reach.0.is_finite() && reach.1.is_finite()).then_some(reach)
}

/// The closed form needs space for a full kernel on both sides along each axis.
fn has_closed_form(width: f64, height: f64, sigma: f64) -> bool {
    let smallest = 2.0 * (3.0 * sigma).ceil() + 1.0;
    width >= smallest && height >= smallest
}

fn axis_aligned(rect: Rect, transform: &Transform) -> Option<[f64; 4]> {
    let m = transform.elements.map(|row| row.map(f64::from));
    if !transform.scales_and_translates() {
        return None;
    }
    let [left, top, right, bottom] = rect.edges().map(f64::from);
    let (x0, x1) = (m[0][0] * left + m[0][3], m[0][0] * right + m[0][3]);
    let (y0, y1) = (m[1][1] * top + m[1][3], m[1][1] * bottom + m[1][3]);
    let edges = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
    edges.iter().all(|value| value.is_finite()).then_some(edges)
}

fn masks_bounds(atlas: &Atlas, masks: &[MaskPlacement]) -> Option<Edges> {
    masks
        .iter()
        .filter(|mask| atlas.texture_for(mask.location).is_some())
        .map(|mask| {
            let (x, y) = (i64::from(mask.x), i64::from(mask.y));
            let size = mask.location.rect;
            [x, y, x + i64::from(size.width), y + i64::from(size.height)]
        })
        .reduce(union)
}

pub(crate) fn coverage_bounds(coverage: &Coverage) -> Option<Edges> {
    let clip = coverage.clip();
    let origin = (i64::from(clip.x), i64::from(clip.y));
    coverage
        .quads()
        .map(|quad| {
            let (x, y) = (origin.0 + i64::from(quad.x), origin.1 + i64::from(quad.y));
            [x, y, x + i64::from(quad.width), y + i64::from(quad.height)]
        })
        .reduce(union)
}

pub(crate) fn then_scale_and_translate(transform: &Transform, scale: f32, offset_x: f32, offset_y: f32) -> Transform {
    let mut result = *transform;
    for column in 0..4 {
        let w = transform.elements[3][column];
        result.elements[0][column] = transform.elements[0][column] * scale + offset_x * w;
        result.elements[1][column] = transform.elements[1][column] * scale + offset_y * w;
    }
    result
}

#[derive(Clone, Copy)]
enum RasterClip<'a> {
    RoundedRect(ClampedRoundedRect),
    Coverage(&'a Coverage, Edges, Option<Edges>),
}

struct RasterShadow<'a> {
    shape: JobShape<'a>,
    inverted: bool,
    bounds: Edges,
    drawn: Edges,
    clip: Option<(u32, RasterClip<'a>)>,
    sigma: f64,
    scale: u32,
    reach: i64,
    kernel: Option<KernelRef>,
    closed_form: Option<[f64; 4]>,
}

type CacheJobs<'a> = (ShadowJob<'a>, Option<ShadowJob<'a>>);

/// The space for a shadow and its coverage clip in a new batch of cached regions.
#[derive(Default)]
pub struct ShadowCacheRequirements {
    pub source: IntRect,
    pub scale: u32,
    pub reach: u32,
    pub level_size: (u32, u32),
    pub clip: Option<IntRect>,
    pub staging: Option<(u32, u32)>,
    pub upload_bytes: usize,
    pub fits: bool,
}

pub fn shadow_cache_requirements(
    shadow: &Shadow<'_>,
    scissor: IntRect,
    max_side: u32,
    alpha_bytes: usize,
) -> Option<ShadowCacheRequirements> {
    let rounded = matches!(shadow.shape, ShadowShape::RoundedRect(_) | ShadowShape::Inset { .. });
    if rounded && (shadow.transform.scales_and_translates() || plan_analytic(shadow).is_some()) {
        return None;
    }
    let Some(raster) = plan_raster(shadow, edges_of(scissor), &mut KernelTable::default()).ok()? else {
        return Some(ShadowCacheRequirements {
            fits: true,
            ..ShadowCacheRequirements::default()
        });
    };
    let side = SCRATCH_SIDE.min(max_side);
    raster
        .cache_jobs(side, alpha_bytes)
        .map(|(_, requirements)| requirements)
}

impl ShadowCacheRequirements {
    pub fn region_texels(&self) -> u64 {
        let (width, height) = self.level_size;
        2 * u64::from(width) * u64::from(height)
            + self.clip.map_or(0, |rect| rect.width as u64 * rect.height as u64)
            + self
                .staging
                .map_or(0, |(width, height)| u64::from(width) * u64::from(height))
    }
}

impl<'a> RasterShadow<'a> {
    fn cache_jobs(&self, side: u32, alpha_bytes: usize) -> Option<(CacheJobs<'a>, ShadowCacheRequirements)> {
        let whole = outset(self.bounds, self.reach, self.reach);
        let make = |region, cut| {
            let clip = match self.clip {
                Some((_, RasterClip::Coverage(coverage, bounds, used))) => {
                    if cut { used } else { Some(bounds) }.and_then(|region| coverage_clip_job(coverage, bounds, region))
                }
                _ => None,
            };
            let job = ShadowJob {
                shape: self.shape,
                region,
                scale: self.scale,
                kernel: self.kernel,
                needs_scissor: cut,
            };
            let mut requirements = ShadowCacheRequirements {
                source: job.region,
                scale: self.scale,
                reach: self.reach as u32,
                level_size: job.level_size(),
                clip: clip.map(|job| job.region),
                staging: job.staging_size(side),
                upload_bytes: job.cache_alpha_bytes(side) + clip.map_or(0, |job| job.alpha_bytes()),
                fits: false,
            };
            requirements.fits = job.fits_cache(side)
                && requirements.region_texels() <= MAX_SHADOW_REGION_TEXELS
                && requirements.upload_bytes <= alpha_bytes
                && clip.is_none_or(|clip| {
                    let (w, h) = job.level_size();
                    let mut scratch = guillotiere::AtlasAllocator::new(guillotiere::size2(side as i32, side as i32));
                    scratch.allocate(guillotiere::size2(w as i32, h as i32)).is_some()
                        && scratch
                            .allocate(guillotiere::size2(clip.region.width, clip.region.height))
                            .is_some()
                });
            ((job, clip), requirements)
        };
        let preferred = if self.bounds == NO_LIMIT {
            None
        } else if matches!(self.shape, JobShape::RoundedRect { transform, .. } if !transform.scales_and_translates()) {
            self.rounded_job(side)
                .ok()
                .flatten()
                .map(|job| (job.region, job.needs_scissor))
        } else {
            to_int_rect(whole).map(|region| (region, false))
        };
        if let Some((region, cut)) = preferred {
            let made = make(region, cut);
            if made.1.fits {
                return Some(made);
            }
        }
        // Keep the sample grid of the whole shadow when a part cuts its region.
        let scale = i64::from(self.scale);
        let Some(cut) = intersect(whole, outset(self.drawn, self.reach, self.reach)) else {
            return self
                .inverted
                .then(|| make(IntRect::new(self.drawn[0] as i32, self.drawn[1] as i32, 1, 1), true));
        };
        let aligned = std::array::from_fn(|i| {
            let anchor = whole[i % 2];
            let edge = cut[i] - anchor;
            let edge = if i < 2 { edge } else { edge + scale - 1 };
            anchor + edge.div_euclid(scale) * scale
        });
        Some(make(to_int_rect(intersect(whole, aligned)?)?, true))
    }

    fn cache_request(
        &self,
        cache: &ShadowCache,
        transform: &Transform,
        data: &mut [[f32; 4]; 6],
        kernels: &mut KernelTable,
        job: Option<ShadowJob<'a>>,
    ) -> Option<(CacheRequest<'a>, u32)> {
        let side = cache.max_region_side();
        let mode = if self.inverted { MODE_INVERTED } else { 0 };
        let stretch = match self.shape {
            JobShape::RoundedRect { rect, radii, .. } if transform.scales_and_translates() => Some((rect, radii)),
            _ => None,
        };
        let (shape, mode) = if let Some((rect, radii)) = stretch {
            (
                stretched_request(self, in_target(rect, radii, transform)?, radii, data)?,
                mode,
            )
        } else {
            let mut job = job?;
            if job.kernel.is_none() {
                job.kernel = Some(kernels.kernel(0.0, 1)?);
            }
            let kind = match job.shape {
                JobShape::Coverage(_) => KEY_COVERAGE,
                JobShape::Masks { .. } => KEY_MASKS,
                JobShape::RoundedRect { .. } => KEY_TRANSFORMED,
            };
            let (hash, length) = content_hash(&job.shape, self.bounds, cache.hasher());
            // A transformed shape includes its position in the hash. Its region must also keep its position,
            // even where the shape extends past the viewer plane and the job is cut into parts.
            let origin = if kind == KEY_TRANSFORMED {
                [0, 0]
            } else {
                [self.bounds[0], self.bounds[1]]
            };
            let key = [
                kind | u64::from(job.scale) << 8,
                self.sigma.to_bits(),
                hash,
                length,
                if job.needs_scissor || kind == KEY_TRANSFORMED {
                    key_pair(i64::from(job.region.x) - origin[0], i64::from(job.region.y) - origin[1])
                } else {
                    0
                },
                if job.needs_scissor || kind == KEY_TRANSFORMED {
                    key_pair(i64::from(job.region.width), i64::from(job.region.height))
                } else {
                    0
                },
                0,
                0,
            ];
            data[1] = [1.0, 0.0, -(job.region.x as f32), job.scale as f32];
            data[2] = [0.0, 1.0, -(job.region.y as f32), 0.0];
            (CacheRequest { key, job }, mode)
        };
        shape.job.fits_cache(side).then_some((shape, mode))
    }

    /// Keep a small region whole so it can be reused. A cut keeps a halo of input past the drawn pixels.
    fn rounded_job(&self, side: u32) -> Result<Option<ShadowJob<'a>>, Dropped> {
        if self.closed_form.is_some() {
            return Err(Dropped);
        }
        let whole = outset(self.bounds, self.reach, self.reach);
        let input = intersect(self.bounds, outset(self.drawn, self.reach, self.reach));
        if input.is_none() && !self.inverted {
            return Ok(None);
        }
        let cut = input.map_or(
            [self.drawn[0], self.drawn[1], self.drawn[0] + 1, self.drawn[1] + 1],
            |input| union(self.drawn, input),
        );
        let area = |edges: Edges| i128::from(edges[2] - edges[0]) * i128::from(edges[3] - edges[1]);
        let whole_is_cheap = area(whole) <= 2 * area(cut)
            || area(whole) <= i128::from(SMALL_REGION_TEXELS) * i128::from(self.scale).pow(2);
        let (region, input) = match to_int_rect(whole) {
            Some(region) if whole_is_cheap => (region, Some(self.bounds)),
            _ => (to_int_rect(cut).ok_or(Dropped)?, input),
        };
        let job = ShadowJob {
            shape: self.shape,
            region,
            scale: self.scale,
            kernel: self.kernel,
            needs_scissor: input != Some(self.bounds),
        };
        if !job.fits_region(side) {
            return Err(Dropped);
        }
        Ok(Some(job))
    }
}

fn coverage_clip_job(coverage: &Coverage, bounds: Edges, region: Edges) -> Option<ShadowJob<'_>> {
    Some(ShadowJob {
        shape: JobShape::Coverage(coverage),
        region: to_int_rect(region)?,
        scale: 1,
        kernel: None,
        needs_scissor: bounds != region,
    })
}

fn plan_raster<'a>(
    shadow: &'a Shadow<'a>,
    scissor: Edges,
    kernels: &mut KernelTable,
) -> Result<Option<RasterShadow<'a>>, Dropped> {
    let transform = shadow.transform;
    let clamped = |rounded: RoundedRect| (rounded.rect, clamped_radii(rounded.radii, rounded.rect));
    let shape = match shadow.shape {
        ShadowShape::RoundedRect(rounded) => {
            let (rect, radii) = clamped(rounded);
            JobShape::RoundedRect { rect, radii, transform }
        }
        ShadowShape::Inset { hole, .. } => {
            if !matches!(shadow.clip, ShadowClip::InsideRoundedRect(_)) {
                return Ok(None);
            }
            let (rect, radii) = clamped(hole);
            JobShape::RoundedRect { rect, radii, transform }
        }
        ShadowShape::Coverage(coverage) => JobShape::Coverage(coverage),
        ShadowShape::Masks { atlas, masks } if atlas.format() == AtlasFormat::Mask => JobShape::Masks { atlas, masks },
        ShadowShape::Masks { .. } => return Ok(None),
    };
    let inset = match shadow.shape {
        ShadowShape::Inset { bounds, .. } => Some(bounds),
        _ => None,
    };
    let center = |[left, top, right, bottom]: [f64; 4]| (0.5 * (left + right), 0.5 * (top + bottom));
    let device = |bounds: Option<Edges>| bounds.map(|bounds| (bounds, center(bounds.map(|x| x as f64))));
    let Some((bounds, middle)) = (match shape {
        JobShape::RoundedRect { rect, .. } => {
            let outer = inset.unwrap_or(rect);
            device_bounds(outer, &transform, NO_LIMIT).map(|bounds| (bounds, center(outer.edges().map(f64::from))))
        }
        JobShape::Coverage(coverage) => device(coverage_bounds(coverage)),
        JobShape::Masks { atlas, masks } => device(masks_bounds(atlas, masks)),
    }) else {
        return Ok(None);
    };
    let sigma = effective_shadow_sigma(&transform, shadow.sigma, middle);
    let scale = blur::level_scale(sigma);
    // A rect whose sides stay parallel to the target has a closed form, whose profile reaches 3 sigma. Other shapes
    // are blurred with a kernel.
    let closed_form = match shape {
        JobShape::RoundedRect {
            rect,
            radii: None,
            transform,
        } if sigma > 0.0 && inset.is_none() => {
            axis_aligned(rect, &transform).filter(|rect| has_closed_form(rect[2] - rect[0], rect[3] - rect[1], sigma))
        }
        _ => None,
    };
    let kernel = if sigma > 0.0 && closed_form.is_none() {
        Some(kernels.kernel(sigma, scale).ok_or(Dropped)?)
    } else {
        None
    };
    let reach = match (closed_form, kernel) {
        (Some(_), _) => (3.0 * sigma).ceil() as i64 + 1,
        (None, Some(kernel)) => i64::from(blur::reach(kernel, scale)),
        (None, None) => 0,
    };

    let Some(mut drawn) = intersect(outset(bounds, reach, reach), scissor) else {
        return Ok(None);
    };
    let clip = match shadow.clip {
        ShadowClip::None => None,
        ShadowClip::InsideRoundedRect(rounded) | ShadowClip::OutsideRoundedRect(rounded) => {
            let inside = matches!(shadow.clip, ShadowClip::InsideRoundedRect(_));
            if inside {
                let Some(used) =
                    device_bounds(rounded.rect, &transform, scissor).and_then(|bounds| intersect(drawn, bounds))
                else {
                    return Ok(None);
                };
                drawn = used;
            }
            (!rounded.rect.is_empty_or_invalid()).then(|| {
                let kind = if inside {
                    CLIP_INSIDE_ROUNDED_RECT
                } else {
                    CLIP_OUTSIDE_ROUNDED_RECT
                };
                (kind, RasterClip::RoundedRect(clamped(rounded)))
            })
        }
        ShadowClip::InsideCoverage(coverage) | ShadowClip::OutsideCoverage(coverage) => {
            let inside = matches!(shadow.clip, ShadowClip::InsideCoverage(_));
            match coverage_bounds(coverage) {
                Some(bounds) => {
                    let used = intersect(drawn, bounds);
                    let kind = if inside {
                        CLIP_INSIDE_COVERAGE
                    } else {
                        CLIP_OUTSIDE_COVERAGE
                    };
                    if inside {
                        let Some(used) = used else {
                            return Ok(None);
                        };
                        drawn = used;
                    }
                    Some((kind, RasterClip::Coverage(coverage, bounds, used)))
                }
                None if inside => return Ok(None),
                None => None,
            }
        }
    };
    let bounds = match shadow.shape {
        ShadowShape::Inset { hole, .. } => device_bounds(hole.rect, &transform, NO_LIMIT).unwrap_or(bounds),
        _ => bounds,
    };
    Ok(Some(RasterShadow {
        shape,
        inverted: inset.is_some(),
        bounds,
        drawn,
        clip,
        sigma,
        scale,
        reach,
        kernel,
        closed_form,
    }))
}

pub(crate) fn is_invisible(shadow: &Shadow<'_>, scissor: Edges, kernels: &mut KernelTable) -> bool {
    shadow.color.alpha == 0
        || Projection::new(&shadow.transform).is_none()
        || matches!(plan_raster(shadow, scissor, kernels), Ok(None))
}

pub(crate) struct AnalyticShadow {
    /// Maps the quads and the rounded rect of the clip to target pixels.
    pub(crate) transform: Transform,
    pub(crate) quad: [f32; 4],
    /// The quads to draw in local space, each with whether it takes the coverage of the clip; see `plan_analytic()`.
    /// Empty ones draw nothing.
    pub(crate) parts: [([f32; 4], bool); MAX_ANALYTIC_PARTS],
    pub(crate) clip_shape: Option<ClampedRoundedRect>,
    pub(crate) color: [f32; 4],
    /// The data of the shadow, see SHADOW_ANALYTIC in primitives.wgsl.
    pub(crate) data: [[f32; 4]; 4],
}

/// Each local axis uses the sigma that its edge would have in target pixels. An inset shadow inverts the hole's
/// coverage.
pub(crate) fn plan_analytic(shadow: &Shadow<'_>) -> Option<AnalyticShadow> {
    let transform = shadow.transform;
    let color = shadow.color.premultiplied();
    if color[3] <= 0.0 {
        return None;
    }
    let (shape, inset) = match shadow.shape {
        ShadowShape::RoundedRect(rounded) => (rounded, None),
        ShadowShape::Inset { bounds, hole } => (hole, Some(bounds)),
        ShadowShape::Coverage(_) | ShadowShape::Masks { .. } => return None,
    };
    let clip = match shadow.clip {
        ShadowClip::None => None,
        ShadowClip::InsideRoundedRect(rounded) | ShadowClip::OutsideRoundedRect(rounded)
            if rounded.rect.is_empty_or_invalid() =>
        {
            matches!(shadow.clip, ShadowClip::OutsideRoundedRect(_)).then_some(())?;
            None
        }
        ShadowClip::InsideRoundedRect(rounded) => Some((rounded, true)),
        ShadowClip::OutsideRoundedRect(rounded) => Some((rounded, false)),
        ShadowClip::InsideCoverage(_) | ShadowClip::OutsideCoverage(_) => return None,
    };
    if shape.rect.is_empty_or_invalid() || (inset.is_some() && !matches!(clip, Some((_, true)))) {
        return None;
    }
    let origin = LocalOrigin::of(shape.rect, &transform);
    let transform = origin.transform(&transform);
    let shape = origin.rounded(shape);
    let clip = clip.map(|(rounded, inside)| (origin.rounded(rounded), inside));
    let projection = Projection::new(&transform)?;
    let [left, top, right, bottom] = inset
        .map_or(shape.rect, |bounds| origin.rect(bounds))
        .edges()
        .map(f64::from);
    let (unit_x, unit_y) = unit_lengths(&transform, (0.5 * (left + right), 0.5 * (top + bottom)));
    let sigma = blur::applied_sigma(f64::from(shadow.sigma) * (unit_x * unit_y).sqrt());
    if sigma <= 0.0 {
        return None;
    }
    // A rect large enough for the closed form without rotation keeps its sigma so the shadow does not jump when it rotates.
    let width = f64::from(shape.rect.width) * unit_x;
    let height = f64::from(shape.rect.height) * unit_y;
    let closed_form =
        inset.is_none() && clamped_radii(shape.radii, shape.rect).is_none() && has_closed_form(width, height, sigma);
    let continuous = if closed_form {
        sigma
    } else {
        blur::coverage_sigma(sigma)
    };
    let drawn = match (inset, clip) {
        (Some(_), Some((rounded, _))) => rounded.rect,
        _ => shape.rect,
    };
    let extents = (shape.rect.edges().map(f64::from), drawn.edges().map(f64::from));
    if !close_to_affine(&projection, extents, (3.0 * sigma).ceil() + 1.0) {
        return None;
    }
    // The blur reaches 3 sigma.
    let edges = shape.rect.edges().map(f64::from);
    let (reach_x, reach_y) = local_reach(&transform, edges, 3.0 * continuous)?;
    let mut quad = [
        edges[0] - reach_x,
        edges[1] - reach_y,
        edges[2] + reach_x,
        edges[3] + reach_y,
    ];
    // The rect of the clip grown by the reach of a pixel, past which the clip leaves each pixel whole, and the box
    // inside it where it covers each pixel fully.
    let mut near = None;
    let mut inside = None;
    if let Some((rounded, is_inside)) = clip {
        let (radii_x, radii_y) = clamped_radii(rounded.radii, rounded.rect).unwrap_or_default();
        let clip_edges = rounded.rect.edges().map(f64::from);
        let (pixel_x, pixel_y) = local_reach(&transform, clip_edges, PIXEL_REACH)?;
        let grown = [
            clip_edges[0] - pixel_x,
            clip_edges[1] - pixel_y,
            clip_edges[2] + pixel_x,
            clip_edges[3] + pixel_y,
        ];
        if is_inside {
            quad = if inset.is_some() {
                grown
            } else {
                intersect_f64(quad, grown)?
            };
        }
        near = Some(grown);
        inside = inside_boxes(rounded.rect, radii_x, radii_y, &transform);
    }
    if !quad.iter().all(|edge| edge.is_finite()) || !(quad[0] < quad[2] && quad[1] < quad[3]) {
        return None;
    }
    // Neighbor cells share edges so the GPU rasterizes without gaps. Only cells along the clip fringe need clip coverage.
    let holes = inside.unwrap_or([None, None]);
    let mut columns = [quad[0]; 8];
    let mut rows = [quad[1]; 8];
    (columns[1], rows[1]) = (quad[2], quad[3]);
    let mut count = 2;
    for edges in [near].into_iter().chain(holes).flatten() {
        columns[count..count + 2].copy_from_slice(&[edges[0], edges[2]]);
        rows[count..count + 2].copy_from_slice(&[edges[1], edges[3]]);
        count += 2;
    }
    for (values, low, high) in [(&mut columns, quad[0], quad[2]), (&mut rows, quad[1], quad[3])] {
        for value in &mut values[..count] {
            *value = value.clamp(low, high);
        }
        values[..count].sort_by(f64::total_cmp);
    }
    let inside_holes = |x: f64, y: f64| {
        holes
            .iter()
            .flatten()
            .any(|hole| x > hole[0] && x < hole[2] && y > hole[1] && y < hole[3])
    };
    let mut parts = [([0.0; 4], false); MAX_ANALYTIC_PARTS];
    let mut part = 0;
    for column in columns[..count].windows(2) {
        for row in rows[..count].windows(2) {
            if !(column[0] < column[1] && row[0] < row[1]) {
                continue;
            }
            let (x, y) = (0.5 * (column[0] + column[1]), 0.5 * (row[0] + row[1]));
            let in_hole = inside_holes(x, y);
            let clipped = match (clip, near) {
                (Some((_, true)), _) => !in_hole,
                (Some((_, false)), Some(_)) if in_hole => continue,
                (Some((_, false)), Some(near)) => x > near[0] && x < near[2] && y > near[1] && y < near[3],
                _ => false,
            };
            parts[part] = ([column[0], row[0], column[1], row[1]].map(|edge| edge as f32), clipped);
            part += 1;
        }
    }
    let radii = clamped_radii(shape.radii, shape.rect);
    let (radii_x, radii_y) = radii.unwrap_or_default();
    let clip_kind = match clip {
        Some((_, true)) => CLIP_INSIDE_ROUNDED_RECT,
        Some((_, false)) => CLIP_OUTSIDE_ROUNDED_RECT,
        None => 0,
    };
    let mode = MODE_ANALYTIC | if inset.is_some() { MODE_INVERTED } else { 0 } | clip_kind << MODE_CLIP_SHIFT;
    let data = [
        shape.rect.edges(),
        radii_x,
        [(1.0 / continuous) as f32, 0.0, 0.0, mode as f32],
        radii_y,
    ];
    Some(AnalyticShadow {
        transform,
        quad: quad.map(|edge| edge as f32),
        parts,
        clip_shape: clip.map(|(rounded, _)| (rounded.rect, clamped_radii(rounded.radii, rounded.rect))),
        color,
        data,
    })
}

const MAX_CORRELATION: f64 = 0.45;
const MAX_SCALE_CHANGE: f64 = 0.085;

/// The computed shadow is close to its blur in target pixels only if axis correlation and scale variation are small and its
/// footprint is in front of the viewer.
fn close_to_affine(projection: &Projection, (shape, drawn): ([f64; 4], [f64; 4]), reach: f64) -> bool {
    let to_target = &projection.local_to_target;
    let to_local = &projection.target_to_local;
    let corners = |edges: [f64; 4]| {
        [
            (edges[0], edges[1]),
            (edges[2], edges[1]),
            (edges[2], edges[3]),
            (edges[0], edges[3]),
        ]
    };
    // The cosine of the angle between the inverse-map gradients of local x and local y. Their common w factor cancels.
    let correlation = |local_x: f64, local_y: f64| {
        let gradient_x = (
            to_local[0][0] - local_x * to_local[2][0],
            to_local[0][1] - local_x * to_local[2][1],
        );
        let gradient_y = (
            to_local[1][0] - local_y * to_local[2][0],
            to_local[1][1] - local_y * to_local[2][1],
        );
        let dot = gradient_x.0 * gradient_y.0 + gradient_x.1 * gradient_y.1;
        let lengths = (gradient_x.0 * gradient_x.0 + gradient_x.1 * gradient_x.1)
            * (gradient_y.0 * gradient_y.0 + gradient_y.1 * gradient_y.1);
        dot.abs() / lengths.sqrt()
    };
    let has_perspective = to_local[2][0] != 0.0 || to_local[2][1] != 0.0;
    if !has_perspective {
        return correlation(0.0, 0.0) <= MAX_CORRELATION;
    }
    let middle = (0.5 * (shape[0] + shape[2]), 0.5 * (shape[1] + shape[3]));
    let mut largest_correlation: f64 = 0.0;
    for (x, y) in corners(shape).into_iter().chain([middle]) {
        let w = apply(to_target, [x, y, 1.0])[2];
        if w.is_nan() || w <= 1e-9 {
            return false;
        }
        largest_correlation = largest_correlation.max(correlation(x, y));
    }
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for (x, y) in corners(drawn) {
        let [target_x, target_y, w] = apply(to_target, [x, y, 1.0]);
        if w.is_nan() || w <= 1e-9 {
            return false;
        }
        let (x, y) = (target_x / w, target_y / w);
        bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
    }
    let grown = [
        bounds[0] - reach,
        bounds[1] - reach,
        bounds[2] + reach,
        bounds[3] + reach,
    ];
    // The w of the map from target pixels to local space is 1 over the w of the local point, and changes along the
    // target as its first two entries say.
    let w = corners(grown).map(|(x, y)| to_local[2][0] * x + to_local[2][1] * y + to_local[2][2]);
    if !w.iter().all(|w| *w > 0.0) {
        return false;
    }
    let smallest = w.into_iter().fold(f64::INFINITY, f64::min);
    let scale_change = reach * hypot(to_local[2][0], to_local[2][1]) / smallest;
    largest_correlation <= MAX_CORRELATION && scale_change <= MAX_SCALE_CHANGE
}

pub(crate) const MAX_ANALYTIC_PARTS: usize = 49;

/// Half the extent of a pixel along a local axis is at most 1 / sqrt(2) of the length of the gradient of that local coordinate.
const PIXEL_REACH: f64 = 0.75;

/// A pixel centered in either interior strip less the reach of a whole pixel has full coverage.
fn inside_boxes(
    rect: Rect,
    radii_x: [f32; 4],
    radii_y: [f32; 4],
    transform: &Transform,
) -> Option<[Option<[f64; 4]>; 2]> {
    let [rx, ry] = [radii_x, radii_y].map(|radii| radii.map(f64::from));
    let [left, top, right, bottom] = rect.edges().map(f64::from);
    let (reach_x, reach_y) = local_reach(transform, [left, top, right, bottom], PIXEL_REACH)?;
    let shrunk = |edges: [f64; 4]| {
        let hole = [
            edges[0] + reach_x,
            edges[1] + reach_y,
            edges[2] - reach_x,
            edges[3] - reach_y,
        ];
        (hole[0] < hole[2] && hole[1] < hole[3]).then_some(hole)
    };
    Some([
        shrunk([left, top + ry[0].max(ry[1]), right, bottom - ry[2].max(ry[3])]),
        shrunk([left + rx[0].max(rx[3]), top, right - rx[1].max(rx[2]), bottom]),
    ])
}

fn intersect_f64(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let edges = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (edges[0] < edges[2] && edges[1] < edges[3]).then_some(edges)
}

pub(crate) struct CacheRequest<'a> {
    pub(crate) key: CacheKey,
    pub(crate) job: ShadowJob<'a>,
}

const KEY_ROUNDED_RECT: u64 = 1;
const KEY_COVERAGE: u64 = 2;
const KEY_MASKS: u64 = 3;
const KEY_CLIP: u64 = 4;
const KEY_TRANSFORMED: u64 = 5;

/// primitives.wgsl has the same values. The inset bit inverts the computed coverage.
const MODE_INVERTED: u32 = 1;
const MODE_CLOSED_FORM: u32 = 2;
const MODE_ANALYTIC: u32 = 4;
/// The clip, as CLIP_* above, in the bits from here up.
const MODE_CLIP_SHIFT: u32 = 3;

pub(crate) struct FillShadow<'a> {
    pub(crate) shape: Option<CacheRequest<'a>>,
    /// For a clip by coverage: the coverage, as a region of its own.
    pub(crate) clip: Option<CacheRequest<'a>>,
    pub(crate) clip_path: Option<(&'a Coverage, Edges, bool)>,
    pub(crate) transform: Transform,
    /// The quad to draw, in local space, and the rounded rect of a clip in local space.
    pub(crate) quad: [f32; 4],
    pub(crate) target_quad: bool,
    pub(crate) clip_shape: Option<ClampedRoundedRect>,
    pub(crate) holes: Option<[Edges; 2]>,
    pub(crate) color: [f32; 4],
    /// The data of the shadow, without the places of its regions in the page, which the cache gives.
    pub(crate) data: [[f32; 4]; 6],
}

const NO_LIMIT: Edges = [-(1 << 40), -(1 << 40), 1 << 40, 1 << 40];

struct TargetShape {
    /// The edges, and the radii in the order top-left, top-right, bottom-right, bottom-left.
    edges: [f64; 4],
    radii_x: [f32; 4],
    radii_y: [f32; 4],
}

fn in_target(rect: Rect, radii: Option<([f32; 4], [f32; 4])>, transform: &Transform) -> Option<TargetShape> {
    let edges = axis_aligned(rect, transform)?;
    let (radii_x, radii_y) = radii.unwrap_or_default();
    let m = &transform.elements;
    let (scale_x, scale_y) = (f64::from(m[0][0]), f64::from(m[1][1]));
    if scale_x == 0.0 || scale_y == 0.0 {
        return None;
    }
    // A negative scale flips the shape, which moves its corners.
    let corner = |index: usize| {
        let flip_x = [1, 0, 3, 2];
        let flip_y = [3, 2, 1, 0];
        let index = if scale_x < 0.0 { flip_x[index] } else { index };
        if scale_y < 0.0 { flip_y[index] } else { index }
    };
    Some(TargetShape {
        edges,
        radii_x: std::array::from_fn(|index| (f64::from(radii_x[corner(index)]) * scale_x.abs()) as f32),
        radii_y: std::array::from_fn(|index| (f64::from(radii_y[corner(index)]) * scale_y.abs()) as f32),
    })
}

/// Far enough from the corners, the blurred coverage of a rounded rect is the same along its straight middle.
/// Shortening by multiples of the level scale preserves the sample grid.
fn stretch(low: f64, high: f64, corners: (f64, f64), scale: u32, radius: u32) -> (f64, f64) {
    let scale_f = f64::from(scale);
    let first_straight = ((low + corners.0 + scale_f) / scale_f).ceil();
    let last_straight = ((high - corners.1 - scale_f) / scale_f).floor() - 1.0;
    let (first, last) = (first_straight + f64::from(radius), last_straight - f64::from(radius));
    let keep = if scale == 1 { 1.0 } else { 2.0 };
    let straight = last - first + 1.0;
    if straight.is_nan() || straight <= keep || !first.is_finite() {
        return (0.0, 0.0);
    }
    let shift = (straight - keep) * scale_f;
    // At full resolution, the center of the first straight texel. At a level, the point between the two kept texels.
    let anchor = if scale == 1 {
        first + 0.5
    } else {
        (first + 1.0) * scale_f
    };
    (anchor, shift)
}

fn key_pair(x: i64, y: i64) -> u64 {
    u64::from(x as u32) << 32 | u64::from(y as u32)
}

fn pack(high: f32, low: f32) -> u64 {
    u64::from(high.to_bits()) << 32 | u64::from(low.to_bits())
}

/// A hash of the texels of a coverage or of masks, relative to the top-left corner of their bounds, and the number of
/// bytes that went into it.
fn content_hash(shape: &JobShape<'_>, bounds: Edges, mut hasher: impl Hasher) -> (u64, u64) {
    let mut length = 0u64;
    match *shape {
        JobShape::Coverage(coverage) => {
            let clip = coverage.clip();
            let origin = (i64::from(clip.x) - bounds[0], i64::from(clip.y) - bounds[1]);
            hasher.write_i64(origin.0);
            hasher.write_i64(origin.1);
            for quad in coverage.quads() {
                hasher.write_u16(quad.x);
                hasher.write_u16(quad.y);
                hasher.write_u16(quad.width);
                hasher.write_u16(quad.height);
                match quad.alpha_column {
                    Some(column) => {
                        let start = column as usize * 4;
                        let bytes = coverage
                            .alphas()
                            .get(start..start + usize::from(quad.width) * 4)
                            .unwrap_or(&[]);
                        hasher.write(bytes);
                        length += bytes.len() as u64 + 8;
                    }
                    None => {
                        hasher.write_u8(255);
                        length += 9;
                    }
                }
            }
        }
        JobShape::Masks { atlas, masks } => {
            for mask in masks {
                let size = mask.location.rect;
                let read = atlas.read_rows(mask.location, |row| {
                    hasher.write(row);
                    length += row.len() as u64;
                });
                if read {
                    hasher.write_i64(i64::from(mask.x) - bounds[0]);
                    hasher.write_i64(i64::from(mask.y) - bounds[1]);
                    hasher.write_i32(size.width);
                    hasher.write_i32(size.height);
                    length += 24;
                }
            }
        }
        JobShape::RoundedRect { rect, radii, transform } => {
            for value in [rect.x, rect.y, rect.width, rect.height]
                .into_iter()
                .chain(transform.elements.into_iter().flatten())
            {
                hasher.write_u32(value.to_bits());
                length += 4;
            }
            let (x, y) = radii.unwrap_or_default();
            for value in x.into_iter().chain(y) {
                hasher.write_u32(value.to_bits());
                length += 4;
            }
        }
    }
    (hasher.finish(), length)
}

fn stretched_request<'a>(
    raster: &RasterShadow<'a>,
    frame: TargetShape,
    radii: Option<([f32; 4], [f32; 4])>,
    data: &mut [[f32; 4]; 6],
) -> Option<CacheRequest<'a>> {
    let (scale, kernel, sigma) = (raster.scale, raster.kernel?, raster.sigma);
    let [frame_left, frame_top, frame_right, frame_bottom] = frame.edges;
    let reach_f = raster.reach as f64;
    // The region starts 1 + reach pixels before the whole pixel at or before the shape, as the region of
    // `plan()` does.
    let (base_x, base_y) = (frame_left.floor(), frame_top.floor());
    let origin = (base_x - 1.0 - reach_f, base_y - 1.0 - reach_f);
    let corners_x = (
        f64::from(frame.radii_x[0].max(frame.radii_x[3])),
        f64::from(frame.radii_x[1].max(frame.radii_x[2])),
    );
    let corners_y = (
        f64::from(frame.radii_y[0].max(frame.radii_y[1])),
        f64::from(frame.radii_y[3].max(frame.radii_y[2])),
    );
    let (anchor_x, shift_x) = stretch(
        frame_left - origin.0,
        frame_right - origin.0,
        corners_x,
        scale,
        kernel.radius,
    );
    let (anchor_y, shift_y) = stretch(
        frame_top - origin.1,
        frame_bottom - origin.1,
        corners_y,
        scale,
        kernel.radius,
    );
    // The shape of the region, with its top-left corner in the pixel at (0, 0).
    let small = [
        (frame_left - base_x) as f32,
        (frame_top - base_y) as f32,
        (frame_right - base_x - shift_x) as f32,
        (frame_bottom - base_y - shift_y) as f32,
    ];
    let small_rect = Rect::new(small[0], small[1], small[2] - small[0], small[3] - small[1]);
    let small_radii = radii.map(|_| (frame.radii_x, frame.radii_y));
    let region = outset(
        device_bounds(small_rect, &Transform::IDENTITY, NO_LIMIT)?,
        raster.reach,
        raster.reach,
    );
    let key = [
        KEY_ROUNDED_RECT | u64::from(scale) << 8,
        sigma.to_bits(),
        pack(small[0], small[1]),
        pack(small_rect.width, small_rect.height),
        pack(frame.radii_x[0], frame.radii_x[1]),
        pack(frame.radii_x[2], frame.radii_x[3]),
        pack(frame.radii_y[0], frame.radii_y[1]),
        pack(frame.radii_y[2], frame.radii_y[3]),
    ];
    let job = ShadowJob {
        shape: JobShape::RoundedRect {
            rect: small_rect,
            radii: small_radii,
            transform: Transform::IDENTITY,
        },
        region: to_int_rect(region)?,
        scale,
        kernel: Some(kernel),
        needs_scissor: false,
    };
    data[1] = [1.0, 0.0, -origin.0, f64::from(scale)].map(|value| value as f32);
    data[2] = [0.0, 1.0, -origin.1, 0.0].map(|value| value as f32);
    data[3] = [anchor_x, anchor_y, shift_x, shift_y].map(|value| value as f32);
    Some(CacheRequest { key, job })
}

pub(crate) fn plan_fill<'a>(
    shadow: &'a Shadow<'a>,
    scissor: Edges,
    kernels: &mut KernelTable,
    cache: Option<&ShadowCache>,
    alpha_bytes: usize,
) -> Option<FillShadow<'a>> {
    let color = shadow.color.premultiplied();
    let transform = shadow.transform;
    let is_rounded_rect = matches!(shadow.shape, ShadowShape::RoundedRect(_) | ShadowShape::Inset { .. });
    let target_quad = is_rounded_rect && !transform.scales_and_translates();
    if color[3] <= 0.0 {
        return None;
    }
    let raster = plan_raster(shadow, scissor, kernels).ok()??;
    let (job, clip_job) = if !is_rounded_rect || target_quad {
        let ((job, clip), requirements) = raster.cache_jobs(cache?.max_region_side(), alpha_bytes)?;
        requirements.fits.then_some((Some(job), clip))?
    } else {
        (None, None)
    };
    let mut data = [[0.0; 4]; 6];
    let (shape, mode) = if let Some(rect) = raster.closed_form {
        data[0] = rect.map(|edge| edge as f32);
        data[2][0] = raster.sigma as f32;
        (None, MODE_CLOSED_FORM)
    } else {
        let cache = cache.filter(|cache| cache.page().is_some())?;
        let (shape, mode) = raster.cache_request(cache, &transform, &mut data, kernels, job)?;
        (Some(shape), mode)
    };
    let mut instance_transform = if is_rounded_rect {
        transform
    } else {
        Transform::IDENTITY
    };
    let mut clip_shape = None;
    let mut clip = None;
    let mut clip_path = None;
    let clip_kind = raster.clip.map_or(0, |(kind, _)| kind);
    match raster.clip {
        Some((_, RasterClip::RoundedRect(rounded))) => {
            if !is_rounded_rect {
                in_target(rounded.0, None, &transform)?;
                instance_transform = transform;
            }
            clip_shape = Some(rounded);
        }
        Some((kind, RasterClip::Coverage(coverage, _, Some(_)))) if mode == MODE_CLOSED_FORM => {
            clip_path = Some((coverage, raster.drawn, kind == CLIP_INSIDE_COVERAGE));
        }
        Some((_, RasterClip::Coverage(..))) if mode == MODE_CLOSED_FORM => {}
        Some((_, RasterClip::Coverage(coverage, bounds, _))) => {
            let cache = cache?;
            if let Some(mut job) = clip_job.or_else(|| {
                (is_rounded_rect && !target_quad)
                    .then(|| coverage_clip_job(coverage, bounds, bounds))
                    .flatten()
            }) {
                if !job.fits_region(cache.max_region_side()) {
                    return None;
                }
                job.kernel = Some(kernels.kernel(0.0, 1)?);
                let (hash, length) = content_hash(&job.shape, bounds, cache.hasher());
                let region = job.region;
                let key = [
                    KEY_CLIP,
                    0,
                    hash,
                    length,
                    if job.needs_scissor {
                        key_pair(i64::from(region.x) - bounds[0], i64::from(region.y) - bounds[1])
                    } else {
                        0
                    },
                    if job.needs_scissor {
                        key_pair(i64::from(region.width), i64::from(region.height))
                    } else {
                        0
                    },
                    0,
                    0,
                ];
                clip = Some(CacheRequest { key, job });
            } else if clip_kind == CLIP_INSIDE_COVERAGE {
                return None;
            }
        }
        None => {}
    }
    // The instance is in the local space of its clip, or else of its shape, near either.
    let origin = match (clip_shape, shadow.shape) {
        (Some((rect, _)), _) => LocalOrigin::of(rect, &instance_transform),
        (None, ShadowShape::RoundedRect(rounded)) => LocalOrigin::of(rounded.rect, &instance_transform),
        (None, _) => LocalOrigin::ZERO,
    };
    let moved_transform = origin.transform(&instance_transform);
    let quad = if target_quad {
        raster.drawn.map(|edge| edge as f32)
    } else {
        local_rect(raster.drawn, &moved_transform)?
    };
    let clip_kind = if matches!(raster.clip, Some((CLIP_OUTSIDE_COVERAGE, _))) && clip.is_none() && clip_path.is_none()
    {
        0
    } else {
        clip_kind
    };
    data[2][3] = (mode | clip_kind << MODE_CLIP_SHIFT) as f32;
    let holes = clip_shape
        .filter(|_| !target_quad && clip_kind == CLIP_OUTSIDE_ROUNDED_RECT)
        .and_then(|(rect, radii)| {
            let (radii_x, radii_y) = radii.unwrap_or_default();
            crate::clip::covered_pixels(rect, radii_x, radii_y, &instance_transform)
        });
    Some(FillShadow {
        shape,
        clip,
        clip_path,
        transform: moved_transform,
        quad,
        target_quad,
        clip_shape: clip_shape.map(|(rect, radii)| (origin.rect(rect), radii)),
        holes,
        color,
        data,
    })
}

/// The rect in local space that the transform, which only scales and translates, maps to the pixels of `edges`.
fn local_rect(edges: Edges, transform: &Transform) -> Option<[f32; 4]> {
    let m = transform.elements.map(|row| row.map(f64::from));
    let (scale_x, scale_y) = (m[0][0], m[1][1]);
    if m[0][1] != 0.0 || m[1][0] != 0.0 || scale_x == 0.0 || scale_y == 0.0 {
        return None;
    }
    let x = |edge: i64| (edge as f64 - m[0][3]) / scale_x;
    let y = |edge: i64| (edge as f64 - m[1][3]) / scale_y;
    let (x0, x1, y0, y1) = (x(edges[0]), x(edges[2]), y(edges[1]), y(edges[3]));
    let rect = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)].map(|edge| edge as f32);
    rect.iter().all(|edge| edge.is_finite()).then_some(rect)
}
