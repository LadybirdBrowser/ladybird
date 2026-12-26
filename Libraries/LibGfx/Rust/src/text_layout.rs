/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::font::{FontFacts, FontHandle};
use crate::geometry::FloatRect;
use crate::{glyph_ink, harfbuzz, text_shaping};
use hashbrown::HashTable;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TextType {
    Common,
    ContextDependent,
    EndPadding,
    Ltr,
    Rtl,
}

impl TryFrom<u8> for TextType {
    type Error = ();

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Common),
            1 => Ok(Self::ContextDependent),
            2 => Ok(Self::EndPadding),
            3 => Ok(Self::Ltr),
            4 => Ok(Self::Rtl),
            _ => Err(()),
        }
    }
}

/// Whether the letters at the edges of a text join letters outside it, as the letters of cursive scripts such as
/// Arabic do when a word is shaped in pieces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct JoiningContext {
    pub joins_before: bool,
    pub joins_after: bool,
}

/// The language text is shaped in, which selects the OpenType language system that a font applies to it: an
/// `hb_language_t`, which HarfBuzz interns for the life of the process, or none for its default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ShapingLanguage(usize);

impl ShapingLanguage {
    /// The language of a BCP 47 tag, such as the value of a lang attribute, or none for an empty tag.
    #[must_use]
    pub fn from_tag(tag: &[u16]) -> Self {
        if tag.is_empty() || tag.iter().any(|&unit| unit > 0x7F) {
            return Self::default();
        }
        let language_of = |bytes: &[u8]| {
            // SAFETY: The text is as long as the length given with it.
            Self(unsafe { harfbuzz::hb_language_from_string(bytes.as_ptr(), bytes.len() as std::ffi::c_int) } as usize)
        };
        let mut buffer = [0u8; 64];
        match buffer.get_mut(..tag.len()) {
            Some(bytes) => {
                for (byte, &unit) in bytes.iter_mut().zip(tag) {
                    *byte = unit as u8;
                }
                language_of(bytes)
            }
            None => language_of(&tag.iter().map(|&unit| unit as u8).collect::<Vec<_>>()),
        }
    }

    /// The language that an OpenType language system tag, such as "TRK", stands for.
    #[must_use]
    pub fn from_opentype_tag(tag: [u8; 4]) -> Self {
        // SAFETY: Any tag maps to a language.
        Self(unsafe { harfbuzz::hb_ot_tag_to_language(u32::from_be_bytes(tag)) } as usize)
    }

    pub(crate) fn as_raw(self) -> *const std::ffi::c_void {
        self.0 as *const std::ffi::c_void
    }
}

/// A glyph as shaping makes it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShapedGlyph {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) length_in_code_units: usize,
    pub(crate) glyph_width: f32,
    pub(crate) glyph_id: u32,
    pub(crate) cluster_start: u32,
    pub(crate) should_paint: bool,
    pub(crate) is_rtl: bool,
}

impl From<PlacedGlyph> for ShapedGlyph {
    fn from(placed: PlacedGlyph) -> Self {
        Self {
            x: placed.x,
            y: placed.y,
            length_in_code_units: placed.glyph.length_in_code_units(),
            glyph_width: placed.glyph.advance,
            glyph_id: u32::from(placed.glyph.glyph_id),
            cluster_start: placed.cluster_start,
            should_paint: placed.glyph.should_paint(),
            is_rtl: placed.is_rtl,
        }
    }
}

const GLYPH_SHOULD_PAINT_BIT: u16 = 1 << 15;
const GLYPH_MAX_LENGTH_IN_CODE_UNITS: usize = (GLYPH_SHOULD_PAINT_BIT - 1) as usize;

/// A glyph of a run: what it draws and how far it moves the pen. Where it sits is up to the run that holds it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct DrawGlyph {
    pub advance: f32,
    pub glyph_id: u16,
    length_and_should_paint: u16,
}

const _: () = assert!(size_of::<DrawGlyph>() == 8);

impl DrawGlyph {
    /// A cluster longer than the glyph can record counts as being as long as it can record.
    #[must_use]
    pub fn new(advance: f32, glyph_id: u32, length_in_code_units: usize, should_paint: bool) -> Self {
        let length = length_in_code_units.min(GLYPH_MAX_LENGTH_IN_CODE_UNITS) as u16;
        Self {
            advance,
            glyph_id: glyph_id as u16,
            length_and_should_paint: length | if should_paint { GLYPH_SHOULD_PAINT_BIT } else { 0 },
        }
    }

    /// How many code units of the text the glyph stands for: none for a glyph that continues the cluster of the glyph
    /// before it.
    #[inline]
    #[must_use]
    pub fn length_in_code_units(&self) -> usize {
        usize::from(self.length_and_should_paint & !GLYPH_SHOULD_PAINT_BIT)
    }

    #[inline]
    #[must_use]
    pub fn should_paint(&self) -> bool {
        self.length_and_should_paint & GLYPH_SHOULD_PAINT_BIT != 0
    }

    fn is_bitwise_equal_to(&self, other: &DrawGlyph) -> bool {
        self.advance.to_bits() == other.advance.to_bits()
            && self.glyph_id == other.glyph_id
            && self.length_and_should_paint == other.length_and_should_paint
    }
}

const PLACEMENT_IS_RTL_BIT: u32 = 1 << 31;

/// Where a run places a glyph, and what the glyph stands for in the text.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GlyphPlacement {
    x: f32,
    y: f32,
    cluster_start_and_is_rtl: u32,
}

const _: () = assert!(size_of::<GlyphPlacement>() == 12);

impl GlyphPlacement {
    fn new(x: f32, y: f32, cluster_start: u32, is_rtl: bool) -> Self {
        assert!(cluster_start < PLACEMENT_IS_RTL_BIT);
        Self {
            x,
            y,
            cluster_start_and_is_rtl: cluster_start | if is_rtl { PLACEMENT_IS_RTL_BIT } else { 0 },
        }
    }

    fn place(self, glyph: DrawGlyph, x_origin: f32, cluster_origin: u32) -> PlacedGlyph {
        PlacedGlyph {
            glyph,
            x: self.x - x_origin,
            y: self.y,
            cluster_start: self.cluster_start().saturating_sub(cluster_origin),
            is_rtl: self.is_rtl(),
        }
    }

    #[inline]
    fn cluster_start(&self) -> u32 {
        self.cluster_start_and_is_rtl & !PLACEMENT_IS_RTL_BIT
    }

    #[inline]
    fn is_rtl(&self) -> bool {
        self.cluster_start_and_is_rtl & PLACEMENT_IS_RTL_BIT != 0
    }
}

/// How far synthetic bold can spread the ink of a font's glyphs past their outlines, in device pixels. The rasterizer
/// decides the stroke, so this allows for the widest it's known to use: It bounds what a run may paint, and isn't a
/// measurement of its ink.
fn synthetic_bold_outset(facts: &FontFacts, scale: f32) -> f32 {
    if !facts.request.synthesis.bold {
        return 0.0;
    }
    (facts.pixel_size * scale / 24.0).max(1.0)
}

/// Conservative bounds of the painted glyphs in device pixels, relative to the run's baseline origin (glyph positions
/// scaled by `scale`, with the font ascent added to y), as x, y, width and height. The box of the glyph origins is grown
/// by the box every glyph of the font fits in, or, where the font records no such box, the tight extents of the glyphs
/// are united instead.
#[must_use]
pub fn glyph_run_bounding_box(font: &FontHandle, glyphs: &GlyphBuffer, scale: f32) -> [f32; 4] {
    let facts = font.facts();
    let Some([min_x, min_y, max_x, max_y]) = glyphs.painted_origins(facts.metrics.ascent, scale) else {
        return [0.0; 4];
    };

    let outset = synthetic_bold_outset(facts, scale);
    let Some(font_bounding_box) = font.bounding_box_of_all_glyphs() else {
        // NB: HarfBuzz slants the extents of a synthetic oblique itself.
        let mut bounds = FloatRect::from_array(glyph_run_ink_bounding_box(font, glyphs, scale));
        if outset > 0.0 && !bounds.is_empty() {
            bounds = bounds.inflated(outset * 2.0, outset * 2.0);
        }
        return [bounds.x, bounds.y, bounds.width, bounds.height];
    };

    let font_units_to_pixels = facts.pixel_size * scale / f32::from(font_bounding_box.units_per_em);
    // Font units have y pointing up, device pixels have y pointing down.
    let mut left = min_x + f32::from(font_bounding_box.x_min) * font_units_to_pixels;
    let mut right = max_x + f32::from(font_bounding_box.x_max) * font_units_to_pixels;
    let mut top = min_y - f32::from(font_bounding_box.y_max) * font_units_to_pixels;
    let mut bottom = max_y - f32::from(font_bounding_box.y_min) * font_units_to_pixels;
    // A synthetic oblique shifts each point of a glyph along the line by its height above the baseline.
    if facts.synthetic_slant != 0.0 {
        let shift_at_top = f32::from(font_bounding_box.y_max) * font_units_to_pixels * facts.synthetic_slant;
        let shift_at_bottom = f32::from(font_bounding_box.y_min) * font_units_to_pixels * facts.synthetic_slant;
        left += shift_at_top.min(shift_at_bottom).min(0.0);
        right += shift_at_top.max(shift_at_bottom).max(0.0);
    }
    left -= outset;
    right += outset;
    top -= outset;
    bottom += outset;
    [left, top, right - left, bottom - top]
}

/// Tight bounds of the ink of the painted glyphs, from their own extents, in the coordinates of
/// `glyph_run_bounding_box()`, as x, y, width and height. Empty if no painted glyph has ink.
#[must_use]
pub fn glyph_run_ink_bounding_box(font: &FontHandle, glyphs: &GlyphBuffer, scale: f32) -> [f32; 4] {
    glyph_ink::ink_bounding_box(font, glyphs.placed(), scale)
}

/// Where the ink of the glyphs crosses the band from `y_top` to `y_bottom`, as pairs of left and right edges, leaving out
/// the glyphs of the clusters that `ignores_cluster` picks out by the code unit offset they start at. The band is in
/// device pixels from the run's origin, which falls at `origin_y`.
#[must_use]
pub fn glyph_run_glyph_intercepts(
    font: &FontHandle,
    glyphs: &GlyphBuffer,
    scale: f32,
    origin_y: f32,
    y_top: f32,
    y_bottom: f32,
    ignores_cluster: impl Fn(u32) -> bool,
) -> Vec<f32> {
    let glyphs = glyphs.placed().filter(|placed| !ignores_cluster(placed.cluster_start));
    glyph_ink::glyph_intercepts(font, glyphs, scale, origin_y, y_top, y_bottom)
}

/// A glyph of a run, with where the run places it and what it stands for in the text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedGlyph {
    pub glyph: DrawGlyph,
    pub x: f32,
    pub y: f32,
    pub cluster_start: u32,
    pub is_rtl: bool,
}

impl PlacedGlyph {
    fn is_bitwise_equal_to(&self, other: &PlacedGlyph) -> bool {
        self.glyph.is_bitwise_equal_to(&other.glyph)
            && self.x.to_bits() == other.x.to_bits()
            && self.y.to_bits() == other.y.to_bits()
            && self.cluster_start == other.cluster_start
            && self.is_rtl == other.is_rtl
    }
}

/// The glyphs of a run in order, each with its placement.
pub struct PlacedGlyphs<'a> {
    glyphs: std::slice::Iter<'a, DrawGlyph>,
    placements: Option<std::slice::Iter<'a, GlyphPlacement>>,
    pen: f32,
    next_cluster_start: u32,
    baseline_y: f32,
}

impl Iterator for PlacedGlyphs<'_> {
    type Item = PlacedGlyph;

    #[inline]
    fn next(&mut self) -> Option<PlacedGlyph> {
        let glyph = *self.glyphs.next()?;
        if let Some(placements) = &mut self.placements {
            return Some(placements.next()?.place(glyph, self.pen, self.next_cluster_start));
        }
        let placed = PlacedGlyph {
            glyph,
            x: self.pen,
            y: self.baseline_y,
            cluster_start: self.next_cluster_start,
            is_rtl: false,
        };
        self.pen += glyph.advance;
        self.next_cluster_start += glyph.length_in_code_units() as u32;
        Some(placed)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.glyphs.size_hint()
    }
}

impl ExactSizeIterator for PlacedGlyphs<'_> {}

#[derive(Clone, Debug)]
enum GlyphStorage<T> {
    Shared(Arc<[T]>),
    Owned(Vec<T>),
    Remainder(Box<GlyphRange<T>>),
}

#[derive(Clone, Debug)]
struct GlyphRange<T> {
    items: Arc<[T]>,
    range: std::ops::Range<usize>,
}

impl<T> Default for GlyphStorage<T> {
    fn default() -> Self {
        Self::Owned(Vec::new())
    }
}

impl<T: Clone> GlyphStorage<T> {
    #[inline]
    fn as_slice(&self) -> &[T] {
        match self {
            Self::Shared(items) => items,
            Self::Owned(items) => items,
            Self::Remainder(view) => &view.items[view.range.clone()],
        }
    }

    fn subrange(&self, range: std::ops::Range<usize>) -> Self {
        let (items, start) = match self {
            Self::Shared(items) => (items.clone(), 0),
            Self::Remainder(view) => (view.items.clone(), view.range.start),
            Self::Owned(items) => (Arc::from(items.as_slice()), 0),
        };
        Self::Remainder(Box::new(GlyphRange {
            items,
            range: start + range.start..start + range.end,
        }))
    }

    fn into_shared(self) -> Self {
        match self {
            Self::Owned(items) => Self::Shared(Arc::from(items)),
            shared => shared,
        }
    }

    fn to_mut(&mut self) -> &mut Vec<T> {
        self.make_mut_reserving(0)
    }

    /// When we have to copy shared glyphs anyway, leave room for the append in the same allocation.
    fn make_mut_reserving(&mut self, additional: usize) -> &mut Vec<T> {
        match self {
            Self::Owned(items) => items.reserve(additional),
            Self::Shared(_) | Self::Remainder(_) => {
                let mut items = Vec::with_capacity(self.as_slice().len() + additional);
                items.extend_from_slice(self.as_slice());
                *self = Self::Owned(items);
            }
        }
        match self {
            Self::Owned(items) => items,
            _ => unreachable!(),
        }
    }
}

/// Shaping gives advances in 1/64ths of a pixel, which an f32 adds up exactly below this.
const MAX_EXACT_PEN_POSITION: f32 = (1u32 << 18) as f32;

/// Check the precision of the advances here so a run without stored placements always has
/// advances that are multiples of 1/64px. Splitting a run or appending it to another one then
/// only needs to check how far the pen moves from zero.
///
/// The placements follow from the glyphs when each glyph starts where the advances of the
/// glyphs before it end, on one baseline, at the code unit where the lengths of the glyphs before it end, in a left to
/// right run. Adding up the advances gives the bits of each position, as `PlacedGlyphs` adds them up.
///
/// Return the total advance for runs that can be appended in one step (see GlyphBuffer::simple_advance),
/// zero for other runs with derived placements, and None when we need to store placements.
fn advance_if_placements_are_derived(shaped: &[ShapedGlyph], glyphs: &[DrawGlyph]) -> Option<f32> {
    let Some(first) = shaped.first() else {
        return Some(0.0);
    };
    let mut end = DerivedPlacementsEnd::default();
    let mut advances_are_nonnegative = true;
    let mut min_pen = 0.0_f32;
    let mut max_pen = 0.0_f32;
    let derived = std::iter::zip(shaped, glyphs).all(|(shaped_glyph, glyph)| {
        let ticks = glyph.advance * 64.0;
        advances_are_nonnegative &= ticks >= 0.0;
        // Every suffix must also fit on the exact grid when a line break moves its first glyph to zero.
        min_pen = min_pen.min(end.pen);
        max_pen = max_pen.max(end.pen);
        !shaped_glyph.is_rtl
            && shaped_glyph.x.to_bits() == end.pen.to_bits()
            && shaped_glyph.y.to_bits() == first.y.to_bits()
            && shaped_glyph.cluster_start == end.code_units
            && ticks.trunc() == ticks
            && end.advance(glyph)
    });
    if !derived || max_pen.max(end.pen) - min_pen.min(end.pen) >= MAX_EXACT_PEN_POSITION {
        None
    } else if advances_are_nonnegative && end.code_units as usize == glyphs.len() {
        Some(end.pen)
    } else {
        Some(0.0)
    }
}

/// Where a run with derived placements ends after appending `glyph_count` glyphs in total.
/// Keeping this across appends avoids adding up all the preceding advances again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DerivedPlacementsEnd {
    glyph_count: usize,
    pen: f32,
    code_units: u32,
}

impl DerivedPlacementsEnd {
    /// Track the position and cluster as `PlacedGlyphs` does, stopping if the addition could round.
    fn advance(&mut self, glyph: &DrawGlyph) -> bool {
        self.pen += glyph.advance;
        self.code_units += glyph.length_in_code_units() as u32;
        self.glyph_count += 1;
        self.pen.abs() < MAX_EXACT_PEN_POSITION
    }

    fn past(mut self, glyphs: &[DrawGlyph]) -> Option<Self> {
        glyphs.iter().all(|glyph| self.advance(glyph)).then_some(self)
    }
}

/// The glyphs of a run, and where the run places them. A run stores no placements where they follow from the glyphs,
/// see `advance_if_placements_are_derived()`, which is what plain left to right text does.
#[derive(Clone, Debug, Default)]
pub struct GlyphBuffer {
    glyphs: GlyphStorage<DrawGlyph>,
    placements: Option<Box<GlyphStorage<GlyphPlacement>>>,
    baseline_y: f32,
    /// The total advance when all advances are nonnegative and the glyph and code unit
    /// counts agree. Zero if unknown, in which case we walk the glyphs as usual.
    simple_advance: f32,
}

const _: () = assert!(size_of::<GlyphBuffer>() == 40);

impl<T> GlyphStorage<T> {
    fn heap_bytes(&self, first_sight: &mut impl FnMut(*const ()) -> bool) -> usize {
        let (items, overhead) = match self {
            Self::Shared(items) => (items, 0),
            Self::Remainder(view) => (&view.items, size_of::<GlyphRange<T>>()),
            Self::Owned(items) => return items.capacity() * size_of::<T>(),
        };
        if first_sight(Arc::as_ptr(items).cast()) {
            overhead + 2 * size_of::<usize>() + size_of_val::<[T]>(items)
        } else {
            overhead
        }
    }
}

impl GlyphBuffer {
    /// The bytes the buffer holds on the heap. Glyphs it shares with other buffers count where `first_sight` says
    /// their allocation is reached for the first time.
    pub fn heap_bytes(&self, mut first_sight: impl FnMut(*const ()) -> bool) -> usize {
        self.glyphs.heap_bytes(&mut first_sight)
            + self.placements.as_ref().map_or(0, |placements| {
                size_of::<GlyphStorage<GlyphPlacement>>() + placements.heap_bytes(&mut first_sight)
            })
    }

    fn from_shaped(shaped: &[ShapedGlyph]) -> Self {
        let glyphs: Arc<[DrawGlyph]> = shaped
            .iter()
            .map(|glyph| {
                DrawGlyph::new(
                    glyph.glyph_width,
                    glyph.glyph_id,
                    glyph.length_in_code_units,
                    glyph.should_paint,
                )
            })
            .collect();
        let advance = advance_if_placements_are_derived(shaped, &glyphs);
        let placements = if advance.is_some() {
            None
        } else {
            Some(Box::new(GlyphStorage::Shared(
                shaped
                    .iter()
                    .map(|glyph| GlyphPlacement::new(glyph.x, glyph.y, glyph.cluster_start, glyph.is_rtl))
                    .collect(),
            )))
        };
        Self {
            glyphs: GlyphStorage::Shared(glyphs),
            simple_advance: advance.unwrap_or_default(),
            baseline_y: shaped.first().map_or(0.0, |glyph| glyph.y),
            placements,
        }
    }

    fn heap_size_in_bytes(&self) -> usize {
        let glyphs = size_of_val(self.glyphs.as_slice());
        let placements = self.placements.as_ref().map_or(0, |placements| {
            size_of::<GlyphStorage<GlyphPlacement>>() + size_of_val(placements.as_slice())
        });
        glyphs + placements
    }

    /// Lets go of the room the buffer keeps for glyphs appended later, for a buffer that is done growing.
    pub fn shrink_to_fit(&mut self) {
        if let GlyphStorage::Owned(glyphs) = &mut self.glyphs {
            glyphs.shrink_to_fit();
        }
        if let Some(GlyphStorage::Owned(placements)) = self.placements.as_deref_mut() {
            placements.shrink_to_fit();
        }
    }

    /// The same glyphs in the form that clones without copying them.
    #[must_use]
    pub fn into_shared(self) -> Self {
        Self {
            glyphs: self.glyphs.into_shared(),
            simple_advance: self.simple_advance,
            placements: self.placements.map(|placements| Box::new(placements.into_shared())),
            baseline_y: self.baseline_y,
        }
    }

    #[inline]
    #[must_use]
    pub fn placed(&self) -> PlacedGlyphs<'_> {
        let (pen, next_cluster_start) = self.placement_origin();
        PlacedGlyphs {
            glyphs: self.glyphs.as_slice().iter(),
            placements: self.placements.as_ref().map(|placements| placements.as_slice().iter()),
            pen,
            next_cluster_start,
            baseline_y: self.baseline_y,
        }
    }

    fn placement_origin(&self) -> (f32, u32) {
        let Some(GlyphStorage::Remainder(view)) = self.placements.as_deref() else {
            return (0.0, 0);
        };
        let first = view.items[view.range.start];
        if view.range.start > 0 || !first.is_rtl() {
            (first.x, first.cluster_start())
        } else {
            // A right-to-left run loses glyphs at its visual end. Only the text offsets move.
            (0.0, view.items[view.range.end - 1].cluster_start())
        }
    }

    /// Right-to-left runs always store placements, so they can be read from either end without walking the run.
    #[must_use]
    pub fn stored_glyph_at(&self, index: usize) -> Option<PlacedGlyph> {
        let placement = self.placements.as_ref()?.as_slice().get(index)?;
        let (x, cluster) = self.placement_origin();
        Some(placement.place(self[index], x, cluster))
    }

    fn painted_origins(&self, ascent: f32, scale: f32) -> Option<[f32; 4]> {
        // With derived placements and nonnegative advances, the first and last origins are the
        // extremes on a common baseline. Advances are exact multiples of 1/64 within the pen limit.
        if self.placements.is_none()
            && self.simple_advance > 0.0
            && scale > 0.0
            && let [first, .., last] = &self[..]
            && first.should_paint()
            && last.should_paint()
        {
            let right = (self.simple_advance - last.advance) * scale;
            let y = (self.baseline_y + ascent) * scale;
            return (right.is_finite() && y.is_finite()).then_some([0.0, y, right, y]);
        }

        let mut has_painted_glyphs = false;
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for placed in self.placed() {
            if !placed.glyph.should_paint() {
                continue;
            }
            let origin_x = placed.x * scale;
            let origin_y = (placed.y + ascent) * scale;
            if !origin_x.is_finite() || !origin_y.is_finite() {
                return None;
            }
            min_x = min_x.min(origin_x);
            min_y = min_y.min(origin_y);
            max_x = max_x.max(origin_x);
            max_y = max_y.max(origin_y);
            has_painted_glyphs = true;
        }
        has_painted_glyphs.then_some([min_x, min_y, max_x, max_y])
    }

    /// The placements of the glyphs, stored from now on.
    fn placements_mut(&mut self) -> &mut Vec<GlyphPlacement> {
        self.placements_mut_reserving(0)
    }

    fn placements_mut_reserving(&mut self, additional: usize) -> &mut Vec<GlyphPlacement> {
        if matches!(self.placements.as_deref(), None | Some(GlyphStorage::Remainder(_))) {
            // Placements kept in a shared range need their origins adjusted as they are copied.
            let mut placements = Vec::with_capacity(self.len() + additional);
            placements.extend(
                self.placed()
                    .map(|placed| GlyphPlacement::new(placed.x, placed.y, placed.cluster_start, placed.is_rtl)),
            );
            self.placements = Some(Box::new(GlyphStorage::Owned(placements)));
        }
        self.placements
            .as_mut()
            .expect("the placements were stored above")
            .make_mut_reserving(additional)
    }

    fn glyphs_mut(&mut self) -> &mut Vec<DrawGlyph> {
        self.simple_advance = 0.0;
        self.glyphs.to_mut()
    }

    pub fn reserve(&mut self, additional_glyphs: usize) {
        self.glyphs.make_mut_reserving(additional_glyphs);
        if self.placements.is_some() {
            self.placements_mut_reserving(additional_glyphs);
        }
    }

    /// Has `update` move each glyph, given its x and y.
    pub fn update_positions(&mut self, mut update: impl FnMut(&DrawGlyph, &mut f32, &mut f32)) {
        self.placements_mut();
        let placements = self.placements.as_mut().expect("the placements are stored").to_mut();
        for (glyph, placement) in std::iter::zip(self.glyphs.as_slice(), placements) {
            update(glyph, &mut placement.x, &mut placement.y);
        }
    }

    /// Moves all glyphs along the block axis.
    pub fn shift_baseline(&mut self, offset: f32) {
        self.baseline_y += offset;
        if self.placements.is_some() {
            for placement in self.placements_mut() {
                placement.y += offset;
            }
        }
    }

    pub fn push_placed(&mut self, placed: PlacedGlyph) {
        self.placements_mut().push(GlyphPlacement::new(
            placed.x,
            placed.y,
            placed.cluster_start,
            placed.is_rtl,
        ));
        self.glyphs_mut().push(placed.glyph);
    }

    /// Appends the glyphs of `run`, moved by `x_offset` and by `cluster_offset` code units into the text, storing where
    /// each of them goes.
    pub fn append_placed(&mut self, run: &GlyphBuffer, x_offset: f32, cluster_offset: u32) {
        self.placements_mut_reserving(run.len())
            .extend(run.placed().map(|placed| {
                GlyphPlacement::new(
                    placed.x + x_offset,
                    placed.y,
                    placed.cluster_start + cluster_offset,
                    placed.is_rtl,
                )
            }));
        self.simple_advance = 0.0;
        self.glyphs.make_mut_reserving(run.len()).extend_from_slice(run);
    }

    pub fn truncate(&mut self, glyph_count: usize) {
        if glyph_count >= self.len() {
            return;
        }
        if let Some(GlyphStorage::Owned(placements)) = self.placements.as_deref_mut() {
            placements.truncate(glyph_count);
        } else if self.placements.is_some() {
            self.placements = Some(Box::new(GlyphStorage::Owned(
                self.placed()
                    .take(glyph_count)
                    .map(|placed| GlyphPlacement::new(placed.x, placed.y, placed.cluster_start, placed.is_rtl))
                    .collect(),
            )));
        }
        self.simple_advance = 0.0;
        match &mut self.glyphs {
            GlyphStorage::Owned(glyphs) => glyphs.truncate(glyph_count),
            _ => self.glyphs = GlyphStorage::Owned(self[..glyph_count].to_vec()),
        }
    }

    pub fn pop(&mut self) {
        if self.placements.is_some() {
            self.placements_mut().pop();
        }
        self.glyphs_mut().pop();
    }

    /// Drops all glyphs outside of `range`, leaving the placement of the others as it is.
    pub fn keep_range(&mut self, range: std::ops::Range<usize>) {
        let placements = self.placements_mut();
        placements.drain(range.end..);
        placements.drain(..range.start);
        let glyphs = self.glyphs_mut();
        glyphs.drain(range.end..);
        glyphs.drain(..range.start);
    }

    fn derived_end(&self) -> Option<DerivedPlacementsEnd> {
        if self.simple_advance > 0.0 {
            return Some(DerivedPlacementsEnd {
                glyph_count: self.len(),
                pen: self.simple_advance,
                code_units: self.len() as u32,
            });
        }
        DerivedPlacementsEnd::default().past(self)
    }

    /// Appends the glyphs of `run` at `x_offset` and at `cluster_offset` code units into the text, if their placements
    /// then still follow from the glyphs, and answers whether it did. `end` is what the last call that appended to this
    /// run left there, if any.
    pub fn append_keeping_placements_derived(
        &mut self,
        end: &mut Option<DerivedPlacementsEnd>,
        run: &GlyphBuffer,
        x_offset: f32,
        cluster_offset: u32,
    ) -> bool {
        if self.placements.is_some()
            || run.placements.is_some()
            || self.baseline_y.to_bits() != run.baseline_y.to_bits()
        {
            return false;
        }
        let Some(current_end) = (*end)
            .filter(|end| end.glyph_count == self.len())
            .or_else(|| self.derived_end())
        else {
            return false;
        };
        if current_end.pen.to_bits() != x_offset.to_bits() || current_end.code_units != cluster_offset {
            return false;
        }
        let new_end = if run.simple_advance > 0.0 {
            // Moving forward on the 1/64px grid, all intermediate positions are exact if the last one is.
            let pen = current_end.pen + run.simple_advance;
            if pen >= MAX_EXACT_PEN_POSITION {
                return false;
            }
            DerivedPlacementsEnd {
                glyph_count: current_end.glyph_count + run.len(),
                pen,
                code_units: current_end.code_units + run.len() as u32,
            }
        } else {
            let Some(end) = current_end.past(run) else {
                return false;
            };
            end
        };
        self.simple_advance = if self.simple_advance > 0.0 && run.simple_advance > 0.0 {
            new_end.pen
        } else {
            0.0
        };
        self.glyphs.make_mut_reserving(run.len()).extend_from_slice(run);
        *end = Some(new_end);
        true
    }

    /// Concatenate runs that advance on the same baseline by their exact
    /// width on the 1/64px grid, without materializing glyph placements.
    pub fn join_simple_shapes<'a>(
        mut shapes: impl Iterator<Item = &'a SharedShape>,
        glyph_count: usize,
    ) -> Option<Self> {
        let first = shapes.next()?;
        let baseline_y = first.glyphs().baseline_y;
        let mut advance = 0.0;
        let mut glyphs = Vec::new();
        for shape in std::iter::once(first).chain(shapes) {
            let run = shape.glyphs();
            if run.placements.is_some()
                || run.simple_advance <= 0.0
                || run.simple_advance != shape.width()
                || run.baseline_y.to_bits() != baseline_y.to_bits()
            {
                return None;
            }
            advance += run.simple_advance;
            if advance >= MAX_EXACT_PEN_POSITION {
                return None;
            }
            if glyphs.is_empty() {
                glyphs.reserve_exact(glyph_count);
            }
            glyphs.extend_from_slice(run);
        }
        Some(Self {
            glyphs: GlyphStorage::Owned(glyphs),
            baseline_y,
            simple_advance: advance,
            placements: None,
        })
    }

    #[must_use]
    pub fn is_remainder(&self) -> bool {
        matches!(self.glyphs, GlyphStorage::Remainder(_))
    }

    /// A line break advances a range in the shared shape. Only the glyphs taken onto the line need copying.
    #[must_use]
    pub fn remainder_from(&self, index: usize) -> Self {
        self.remainder(index..self.len())
    }

    #[must_use]
    pub fn remainder_before(&self, index: usize) -> Self {
        self.remainder(0..index)
    }

    fn remainder(&self, range: std::ops::Range<usize>) -> Self {
        assert!(!range.is_empty());
        Self {
            glyphs: self.glyphs.subrange(range.clone()),
            simple_advance: 0.0,
            placements: self
                .placements
                .as_ref()
                .map(|placements| Box::new(placements.subrange(range))),
            baseline_y: self.baseline_y,
        }
    }
}

impl std::ops::Deref for GlyphBuffer {
    type Target = [DrawGlyph];

    #[inline]
    fn deref(&self) -> &[DrawGlyph] {
        self.glyphs.as_slice()
    }
}

impl PartialEq for GlyphBuffer {
    fn eq(&self, other: &Self) -> bool {
        self.placed().eq(other.placed())
    }
}

#[derive(Debug)]
pub struct ShapedText {
    glyphs: GlyphBuffer,
    width: f32,
    trailing_whitespace_length_in_code_units: usize,
    trailing_whitespace_advance: f32,
    trailing_ascii_whitespace_advance: f32,
}

impl ShapedText {
    #[inline]
    pub fn glyphs(&self) -> &GlyphBuffer {
        &self.glyphs
    }

    #[inline]
    pub fn into_glyphs(self) -> GlyphBuffer {
        self.glyphs
    }

    #[inline]
    pub fn width(&self) -> f32 {
        self.width
    }

    #[inline]
    pub fn trailing_whitespace_length_in_code_units(&self) -> usize {
        self.trailing_whitespace_length_in_code_units
    }

    #[inline]
    pub fn trailing_whitespace_advance(&self) -> f32 {
        self.trailing_whitespace_advance
    }

    /// The advance of the ASCII white space at the very end alone, out of the trailing white space.
    #[inline]
    pub fn trailing_ascii_whitespace_advance(&self) -> f32 {
        self.trailing_ascii_whitespace_advance
    }
}

/// How many bytes the shapes of texts in the cache may hold. A text costs its code units and glyphs, so without this the
/// cache would keep hundreds of megabytes of long lines (of code, say) that were shaped once.
const MAX_SHAPE_CACHE_BYTES: usize = 8 * 1024 * 1024;
/// How many parts the cache has, each behind a lock of its own, so that threads laying out text rarely wait for each
/// other.
const SHAPE_CACHE_SHARD_COUNT: usize = 32;
const MAX_SHAPE_CACHE_BYTES_PER_SHARD: usize = MAX_SHAPE_CACHE_BYTES / SHAPE_CACHE_SHARD_COUNT;

#[derive(Clone, Copy)]
struct ShapeParams {
    text_type: TextType,
    letter_spacing: f32,
    word_spacing: f32,
    joining_context: JoiningContext,
    /// Whether the glyphs are set upright in vertical text, which takes the vertical forms the font has for them.
    vertical_forms: bool,
}

impl ShapeParams {
    // Spacing values are compared bitwise so that, like the C++ shaping cache
    // key, every distinct bit pattern gets its own entry.
    fn matches(&self, other: &ShapeParams) -> bool {
        self.text_type == other.text_type
            && self.letter_spacing.to_bits() == other.letter_spacing.to_bits()
            && self.word_spacing.to_bits() == other.word_spacing.to_bits()
            && self.joining_context == other.joining_context
            && self.vertical_forms == other.vertical_forms
    }

    fn hash(&self, state: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        std::mem::discriminant(&self.text_type).hash(state);
        self.letter_spacing.to_bits().hash(state);
        self.word_spacing.to_bits().hash(state);
    }
}

#[derive(Clone, Debug)]
struct CachedShape {
    glyphs: GlyphBuffer,
    width: f32,
    trailing_whitespace_length_in_code_units: usize,
    trailing_whitespace_advance: f32,
    trailing_ascii_whitespace_advance: f32,
    requires_context_for_breaks: bool,
}

impl CachedShape {
    fn size_in_bytes(&self) -> usize {
        size_of::<CachedShape>() + self.glyphs.heap_size_in_bytes()
    }

    fn is_bitwise_equal_to(&self, other: &CachedShape) -> bool {
        self.width.to_bits() == other.width.to_bits()
            && self.requires_context_for_breaks == other.requires_context_for_breaks
            && self.trailing_whitespace_length_in_code_units == other.trailing_whitespace_length_in_code_units
            && self.trailing_whitespace_advance.to_bits() == other.trailing_whitespace_advance.to_bits()
            && self.trailing_ascii_whitespace_advance.to_bits() == other.trailing_ascii_whitespace_advance.to_bits()
            && self.glyphs.len() == other.glyphs.len()
            && std::iter::zip(self.glyphs.placed(), other.glyphs.placed())
                .all(|(glyph, other_glyph)| glyph.is_bitwise_equal_to(&other_glyph))
    }
}

#[derive(Clone, Debug)]
pub struct SharedShape(Arc<CachedShape>);

impl SharedShape {
    pub fn from_glyphs(
        glyphs: GlyphBuffer,
        width: f32,
        trailing_whitespace_length_in_code_units: usize,
        trailing_whitespace_advance: f32,
        trailing_ascii_whitespace_advance: f32,
    ) -> Self {
        Self(Arc::new(CachedShape {
            glyphs: glyphs.into_shared(),
            width,
            trailing_whitespace_length_in_code_units,
            trailing_whitespace_advance,
            trailing_ascii_whitespace_advance,
            requires_context_for_breaks: true,
        }))
    }

    /// The same shape behind a reference count of its own, for a caller that takes many references to it while other
    /// threads do the same with theirs.
    pub fn with_own_reference_count(&self) -> Self {
        Self(Arc::new(CachedShape::clone(&self.0)))
    }

    #[inline]
    pub fn glyphs(&self) -> &GlyphBuffer {
        &self.0.glyphs
    }

    #[inline]
    pub fn width(&self) -> f32 {
        self.0.width
    }

    #[inline]
    pub fn trailing_whitespace_length_in_code_units(&self) -> usize {
        self.0.trailing_whitespace_length_in_code_units
    }

    #[inline]
    pub fn trailing_whitespace_advance(&self) -> f32 {
        self.0.trailing_whitespace_advance
    }

    /// The advance of the ASCII white space at the very end alone, out of the trailing white space.
    #[inline]
    pub fn trailing_ascii_whitespace_advance(&self) -> f32 {
        self.0.trailing_ascii_whitespace_advance
    }

    /// Whether splitting the text can change its glyphs, so that separately shaped chunks might not reproduce it.
    pub fn requires_context_for_breaks(&self) -> bool {
        self.0.requires_context_for_breaks
    }

    pub fn with_baseline_start(&self, baseline_start_x: f32) -> ShapedText {
        shaped_text_with_baseline_start(&self.0, baseline_start_x)
    }
}

impl PartialEq for SharedShape {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.is_bitwise_equal_to(&other.0)
    }
}

fn median_tick(ticks: impl Iterator<Item = u64>) -> Option<u64> {
    let mut ticks: Vec<u64> = ticks.collect();
    if ticks.is_empty() {
        return None;
    }
    // NB: The lower middle tick, so that eviction at or before it keeps the newer half.
    let median_index = (ticks.len() - 1) / 2;
    let (_, median_tick, _) = ticks.select_nth_unstable(median_index);
    Some(*median_tick)
}

/// What a shape depends on.
#[derive(Clone, Copy)]
struct ShapeKey<'a> {
    font_id: u64,
    language: ShapingLanguage,
    params: ShapeParams,
    text: &'a [u16],
}

struct ShapeCacheEntry {
    text: Box<[u16]>,
    shape: Arc<CachedShape>,
    font_id: u64,
    language: ShapingLanguage,
    params: ShapeParams,
    last_used_tick: AtomicU64,
}

impl ShapeCacheEntry {
    fn key(&self) -> ShapeKey<'_> {
        ShapeKey {
            font_id: self.font_id,
            language: self.language,
            params: self.params,
            text: &self.text,
        }
    }

    /// About what the entry holds: itself, its text, and its shape with the counts of the two allocations it shares.
    fn size_in_bytes(&self) -> usize {
        size_of::<Self>() + size_of_val::<[u16]>(&self.text) + self.shape.size_in_bytes() + 4 * size_of::<usize>()
    }
}

impl ShapeKey<'_> {
    // NB: The params that few texts differ in are only compared, not hashed.
    fn hash(&self, hasher: &foldhash::fast::RandomState) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut state = hasher.build_hasher();
        self.font_id.hash(&mut state);
        self.language.hash(&mut state);
        self.params.hash(&mut state);
        self.text.hash(&mut state);
        state.finish()
    }

    fn matches(&self, other: &ShapeKey) -> bool {
        self.font_id == other.font_id
            && self.language == other.language
            && self.params.matches(&other.params)
            && self.text == other.text
    }
}

/// The part of the cache for the texts whose hashes select it.
// NB: Aligned so that threads taking the locks of different shards do not write to the same cache line.
#[derive(Default)]
#[repr(align(128))]
struct ShapeCacheShard {
    entries: HashTable<ShapeCacheEntry>,
    /// Counts the shapes asked for.
    tick: AtomicU64,
    /// What the entries hold, see `ShapeCacheEntry::size_in_bytes()`.
    bytes: usize,
}

impl ShapeCacheShard {
    fn next_tick(&self) -> u64 {
        self.tick.fetch_add(1, Ordering::Relaxed)
    }

    fn find(&self, hash: u64, key: &ShapeKey) -> Option<Arc<CachedShape>> {
        let entry = self.entries.find(hash, |entry| entry.key().matches(key))?;
        entry.last_used_tick.store(self.next_tick(), Ordering::Relaxed);
        Some(Arc::clone(&entry.shape))
    }

    fn insert(&mut self, hash: u64, key: &ShapeKey, shape: Arc<CachedShape>, hasher: &foldhash::fast::RandomState) {
        let entry = ShapeCacheEntry {
            text: Box::from(key.text),
            shape,
            font_id: key.font_id,
            language: key.language,
            params: key.params,
            last_used_tick: AtomicU64::new(self.next_tick()),
        };
        let entry_bytes = entry.size_in_bytes();
        // NB: Making room for a text that is over the budget by itself would evict all others, and then the text too.
        if entry_bytes > MAX_SHAPE_CACHE_BYTES_PER_SHARD {
            return;
        }
        self.bytes += entry_bytes;
        self.entries
            .insert_unique(hash, entry, |entry| entry.key().hash(hasher));
        // NB: This keeps the text just added, as it is the most recently used one.
        while self.bytes > MAX_SHAPE_CACHE_BYTES_PER_SHARD && self.evict_least_recently_used_half(hasher) {}
    }

    /// Returns whether there were entries to evict.
    fn evict_least_recently_used_half(&mut self, hasher: &foldhash::fast::RandomState) -> bool {
        let Some(threshold) = median_tick(
            self.entries
                .iter()
                .map(|entry| entry.last_used_tick.load(Ordering::Relaxed)),
        ) else {
            return false;
        };
        let bytes = &mut self.bytes;
        self.entries.retain(|entry| {
            let keep = *entry.last_used_tick.get_mut() > threshold;
            if !keep {
                *bytes -= entry.size_in_bytes();
            }
            keep
        });
        // NB: The table keeps its room otherwise, which is as much as it ever held. It keeps room to grow back to
        //     twice what it holds, as an eviction leaves about half of the texts.
        let entry_count = self.entries.len();
        if self.entries.capacity() > 4 * entry_count {
            self.entries
                .shrink_to(2 * entry_count, |entry| entry.key().hash(hasher));
        }
        true
    }
}

/// The shapes of the texts laid out lately. All threads share them, as the threads a document is laid out on mostly
/// shape the same words. Finding a shape only takes a shared lock, so that they do not wait for each other over the
/// most common words.
#[derive(Default)]
struct ShapingCache {
    hasher: foldhash::fast::RandomState,
    shards: [RwLock<ShapeCacheShard>; SHAPE_CACHE_SHARD_COUNT],
}

impl ShapingCache {
    fn shard(&self, hash: u64) -> &RwLock<ShapeCacheShard> {
        // NB: The table of the shard uses the lowest and the highest bits of the hash.
        let index = (hash >> 32) as usize % SHAPE_CACHE_SHARD_COUNT;
        &self.shards[index]
    }

    fn shape_for(&self, key: ShapeKey, shape_uncached: impl FnOnce() -> CachedShape) -> Arc<CachedShape> {
        let hash = key.hash(&self.hasher);
        let shard = self.shard(hash);
        if let Some(shape) = shard.read().unwrap_or_else(PoisonError::into_inner).find(hash, &key) {
            return shape;
        }
        // NB: Other threads can use the shard while this one shapes. One of them may shape the same text meanwhile, and
        //     the first to be done has its shape kept.
        let shape = Arc::new(shape_uncached());
        let mut shard = shard.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(shape) = shard.find(hash, &key) {
            return shape;
        }
        shard.insert(hash, &key, Arc::clone(&shape), &self.hasher);
        shape
    }

    fn clear(&self) {
        for shard in &self.shards {
            let entries = std::mem::take(&mut *shard.write().unwrap_or_else(PoisonError::into_inner));
            drop(entries);
        }
    }
}

static SHAPING_CACHE: LazyLock<ShapingCache> = LazyLock::new(ShapingCache::default);

/// Lets go of every shaped text this library's cache keeps, for a process that is short of memory.
pub fn clear_shaping_cache() {
    SHAPING_CACHE.clear();
}

fn shape_text_uncached(font: &FontHandle, language: ShapingLanguage, text: &[u16], params: ShapeParams) -> CachedShape {
    let shape = text_shaping::shape_text(
        font,
        text,
        params.text_type,
        params.letter_spacing,
        params.word_spacing,
        params.joining_context,
        params.vertical_forms,
        language,
    );
    CachedShape {
        glyphs: GlyphBuffer::from_shaped(&shape.glyphs),
        width: shape.width,
        trailing_whitespace_length_in_code_units: shape.trailing_whitespace_length_in_code_units,
        trailing_whitespace_advance: shape.trailing_whitespace_advance,
        trailing_ascii_whitespace_advance: shape.trailing_ascii_whitespace_advance,
        requires_context_for_breaks: shape.requires_context_for_breaks,
    }
}

fn shaped_text_with_baseline_start(shape: &CachedShape, baseline_start_x: f32) -> ShapedText {
    let mut glyphs = shape.glyphs.clone();
    if baseline_start_x != 0.0 {
        glyphs.update_positions(|_, x, _| *x += baseline_start_x);
    }
    ShapedText {
        glyphs,
        width: shape.width,
        trailing_whitespace_length_in_code_units: shape.trailing_whitespace_length_in_code_units,
        trailing_whitespace_advance: shape.trailing_whitespace_advance,
        trailing_ascii_whitespace_advance: shape.trailing_ascii_whitespace_advance,
    }
}

fn cached_shape(font: &FontHandle, language: ShapingLanguage, text: &[u16], params: ShapeParams) -> Arc<CachedShape> {
    let key = ShapeKey {
        font_id: font.id().0,
        language,
        params,
        text,
    };
    SHAPING_CACHE.shape_for(key, || shape_text_uncached(font, language, text, params))
}

#[allow(clippy::too_many_arguments)]
pub fn shape_text_shared(
    font: &FontHandle,
    text: &[u16],
    text_type: TextType,
    letter_spacing: f32,
    word_spacing: f32,
    joining_context: JoiningContext,
    vertical_forms: bool,
    language: ShapingLanguage,
) -> SharedShape {
    let params = ShapeParams {
        text_type,
        letter_spacing,
        word_spacing,
        joining_context,
        vertical_forms,
    };
    SharedShape(cached_shape(font, language, text, params))
}

#[allow(clippy::too_many_arguments)]
pub fn shaped_text_width(
    font: &FontHandle,
    text: &[u16],
    text_type: TextType,
    letter_spacing: f32,
    word_spacing: f32,
    joining_context: JoiningContext,
    vertical_forms: bool,
    language: ShapingLanguage,
) -> f32 {
    let params = ShapeParams {
        text_type,
        letter_spacing,
        word_spacing,
        joining_context,
        vertical_forms,
    };
    cached_shape(font, language, text, params).width
}

pub fn shape_text(
    font: &FontHandle,
    text: &[u16],
    text_type: TextType,
    baseline_start_x: f32,
    letter_spacing: f32,
    word_spacing: f32,
    language: ShapingLanguage,
) -> ShapedText {
    let params = ShapeParams {
        text_type,
        letter_spacing,
        word_spacing,
        joining_context: JoiningContext::default(),
        vertical_forms: false,
    };
    shaped_text_with_baseline_start(&cached_shape(font, language, text, params), baseline_start_x)
}

#[cfg(test)]
mod glyph_buffer_tests {
    use super::*;

    const ASCENT: f32 = 12.0;

    fn left_to_right_glyph(x: f32, advance: f32, cluster_start: u32) -> ShapedGlyph {
        ShapedGlyph {
            x,
            y: -ASCENT,
            length_in_code_units: 1,
            glyph_width: advance,
            glyph_id: 7,
            cluster_start,
            should_paint: true,
            is_rtl: false,
        }
    }

    fn plain_run() -> Vec<ShapedGlyph> {
        vec![
            left_to_right_glyph(0.0, 8.5, 0),
            left_to_right_glyph(8.5, 4.25, 1),
            left_to_right_glyph(12.75, 8.0, 2),
        ]
    }

    fn assert_places_glyphs_as_shaped(buffer: &GlyphBuffer, shaped: &[ShapedGlyph]) {
        let placed: Vec<ShapedGlyph> = buffer.placed().map(ShapedGlyph::from).collect();
        assert_eq!(placed.len(), shaped.len());
        for (placed, shaped) in std::iter::zip(placed, shaped) {
            assert_eq!(placed.x.to_bits(), shaped.x.to_bits());
            assert_eq!(placed.y.to_bits(), shaped.y.to_bits());
            assert_eq!(placed, *shaped);
        }
    }

    fn assert_stores_placements(shaped: &[ShapedGlyph], expected: bool) {
        let buffer = GlyphBuffer::from_shaped(shaped);
        assert_eq!(buffer.placements.is_some(), expected);
        assert_places_glyphs_as_shaped(&buffer, shaped);
    }

    #[test]
    fn plain_left_to_right_text_stores_no_placements() {
        assert_stores_placements(&plain_run(), false);
        assert_stores_placements(&[], false);
    }

    #[test]
    fn only_painted_origins_set_the_bounds() {
        let mut shaped = plain_run();
        let bounds = |shaped: &[ShapedGlyph]| GlyphBuffer::from_shaped(shaped).painted_origins(ASCENT + 0.25, 2.0);
        assert_eq!(bounds(&shaped), Some([0.0, 0.5, 25.5, 0.5]));
        shaped[0].should_paint = false;
        assert_eq!(bounds(&shaped), Some([17.0, 0.5, 25.5, 0.5]));
        shaped[2].should_paint = false;
        assert_eq!(bounds(&shaped), Some([17.0, 0.5, 17.0, 0.5]));
        shaped[1].should_paint = false;
        assert_eq!(bounds(&shaped), None);
    }

    #[test]
    fn stored_placements_override_the_total_advance_for_bounds() {
        let mut buffer = GlyphBuffer::from_shaped(&plain_run());
        buffer.update_positions(|_, x, y| {
            if *x == 8.5 {
                *x = 32.0;
                *y += 1.0;
            }
        });
        assert_eq!(buffer.painted_origins(ASCENT, 1.0), Some([0.0, 0.0, 32.0, 1.0]));
    }

    #[test]
    fn a_glyph_that_paints_nothing_stays_derivable() {
        let mut shaped = plain_run();
        shaped.insert(
            1,
            ShapedGlyph {
                should_paint: false,
                glyph_width: 0.0,
                ..left_to_right_glyph(8.5, 0.0, 1)
            },
        );
        shaped[2].cluster_start = 2;
        shaped[3].cluster_start = 3;
        assert_stores_placements(&shaped, false);
    }

    #[test]
    fn a_cluster_of_several_glyphs_stores_placements() {
        let mut shaped = plain_run();
        shaped[1].length_in_code_units = 0;
        shaped[1].cluster_start = 0;
        shaped[2].cluster_start = 1;
        assert_stores_placements(&shaped, true);
    }

    #[test]
    fn offsets_store_placements() {
        let mut shaped = plain_run();
        shaped[1].x += 0.5;
        assert_stores_placements(&shaped, true);

        let mut shaped = plain_run();
        shaped[1].y += 0.5;
        assert_stores_placements(&shaped, true);
    }

    #[test]
    fn right_to_left_text_stores_placements() {
        let mut shaped = vec![left_to_right_glyph(0.0, 8.0, 0)];
        shaped[0].is_rtl = true;
        assert_stores_placements(&shaped, true);
    }

    #[test]
    fn clusters_that_do_not_add_up_store_placements() {
        let mut shaped = plain_run();
        shaped[2].cluster_start = 5;
        assert_stores_placements(&shaped, true);

        let mut shaped = plain_run();
        shaped[0].length_in_code_units = GLYPH_MAX_LENGTH_IN_CODE_UNITS + 1;
        shaped[1].cluster_start = shaped[0].length_in_code_units as u32;
        shaped[2].cluster_start = shaped[1].cluster_start + 1;
        let buffer = GlyphBuffer::from_shaped(&shaped);
        assert!(buffer.placements.is_some());
        assert_eq!(buffer.placed().nth(2).unwrap().cluster_start, shaped[2].cluster_start);
    }

    #[test]
    fn advances_that_could_round_store_placements() {
        let mut shaped = plain_run();
        shaped[0].glyph_width = 0.1;
        shaped[1].x = 0.1;
        shaped[2].x = 0.1 + 4.25;
        assert_stores_placements(&shaped, true);

        let mut shaped = plain_run();
        shaped[0].glyph_width = MAX_EXACT_PEN_POSITION;
        shaped[1].x = MAX_EXACT_PEN_POSITION;
        shaped[2].x = MAX_EXACT_PEN_POSITION + 4.25;
        assert_stores_placements(&shaped, true);
    }

    #[test]
    fn negative_zero_positions_store_placements() {
        let mut shaped = plain_run();
        shaped[0].y = -0.0;
        shaped[1].y = 0.0;
        shaped[2].y = 0.0;
        assert_stores_placements(&shaped, true);
    }

    #[test]
    fn truncating_and_shifting_the_baseline_keep_placements_derived() {
        let shaped = plain_run();
        let mut buffer = GlyphBuffer::from_shaped(&shaped);
        buffer.truncate(2);
        buffer.shift_baseline(3.0);
        assert!(buffer.placements.is_none());
        let mut expected = shaped[..2].to_vec();
        for glyph in &mut expected {
            glyph.y += 3.0;
        }
        assert_places_glyphs_as_shaped(&buffer, &expected);
    }

    #[test]
    fn moving_a_glyph_stores_placements_as_they_were() {
        let shaped = plain_run();
        let mut buffer = GlyphBuffer::from_shaped(&shaped);
        buffer.update_positions(|_, _, _| {});
        assert!(buffer.placements.is_some());
        assert_places_glyphs_as_shaped(&buffer, &shaped);
    }

    #[test]
    fn wrapping_a_word_keeps_linear_space_for_the_glyphs() {
        for store_positions in [false, true] {
            let mut shaped: Vec<_> = (0..1024).map(|i| left_to_right_glyph(i as f32, 1.0, i)).collect();
            if store_positions {
                shaped[1].y += 1.0;
            }
            let mut word = GlyphBuffer::from_shaped(&shaped);
            let mut seen = std::collections::HashSet::new();
            let mut bytes = word.heap_bytes(|ptr| seen.insert(ptr));
            while word.len() > 16 {
                let rest = word.remainder_from(16);
                bytes += rest.heap_bytes(|ptr| seen.insert(ptr));
                word.truncate(16);
                bytes += word.heap_bytes(|ptr| seen.insert(ptr));
                word = rest;
            }
            assert!(bytes < 64 * shaped.len(), "{bytes} bytes for {} glyphs", shaped.len());
        }
    }

    #[test]
    fn a_stored_remainder_from_zero_rebases_left_to_right_placements() {
        let mut word = GlyphBuffer::from_shaped(&plain_run());
        word.update_positions(|_, x, _| *x += 0.5);
        let rest = word.remainder_from(0);
        assert_eq!(
            rest.placed().map(|glyph| glyph.cluster_start).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_places_glyphs_as_shaped(&rest, &plain_run());
    }

    #[test]
    fn successive_right_to_left_breaks_move_only_cluster_offsets() {
        let mut shaped = plain_run();
        for (i, glyph) in shaped.iter_mut().rev().enumerate() {
            glyph.is_rtl = true;
            glyph.cluster_start = i as u32;
            glyph.x += 0.5;
        }
        let word = GlyphBuffer::from_shaped(&shaped);
        assert_places_glyphs_as_shaped(&word.remainder_from(0), &shaped);
        let rest = word.remainder_before(2);
        assert_eq!(rest.stored_glyph_at(1).unwrap().cluster_start, 0);
        let mut last = rest.remainder_before(1);
        last.shift_baseline(2.0);
        shaped[0].cluster_start = 0;
        shaped[0].y += 2.0;
        assert_places_glyphs_as_shaped(&last, &shaped[..1]);
    }

    #[test]
    fn a_remainder_starts_at_the_start_of_the_run_and_of_the_text() {
        let shaped = plain_run();
        let expected = [left_to_right_glyph(0.0, 4.25, 0), left_to_right_glyph(4.25, 8.0, 1)];

        let derived = GlyphBuffer::from_shaped(&shaped).remainder_from(1);
        assert!(derived.placements.is_none());
        assert_places_glyphs_as_shaped(&derived, &expected);

        let mut stored = GlyphBuffer::from_shaped(&shaped);
        stored.update_positions(|_, _, _| {});
        let stored = stored.remainder_from(1);
        assert!(stored.placements.is_some());
        assert_places_glyphs_as_shaped(&stored, &expected);
    }

    #[test]
    fn reserving_a_remainder_keeps_its_relative_positions() {
        for rtl in [false, true] {
            let mut shaped = plain_run();
            if rtl {
                for (i, glyph) in shaped.iter_mut().rev().enumerate() {
                    glyph.is_rtl = true;
                    glyph.cluster_start = i as u32;
                    glyph.x += 0.5;
                }
            } else {
                shaped[1].y += 1.0;
            }
            let word = GlyphBuffer::from_shaped(&shaped);
            let mut rest = if rtl {
                word.remainder_before(2)
            } else {
                word.remainder_from(1)
            };
            let placed: Vec<_> = rest.placed().collect();
            rest.reserve(3);
            assert!(rest.placed().eq(placed.iter().copied()));
            for (index, glyph) in placed.into_iter().enumerate() {
                assert_eq!(rest.stored_glyph_at(index), Some(glyph));
            }
            assert_places_glyphs_as_shaped(&word, &shaped);
        }
    }

    #[test]
    fn reserving_space_for_more_glyphs_keeps_the_shape() {
        for positioned in [false, true] {
            let mut shaped = plain_run();
            if positioned {
                shaped[1].y += 1.0;
            }
            let original = GlyphBuffer::from_shaped(&shaped);
            let mut buffer = original.clone();
            buffer.reserve(9);
            assert_eq!(buffer.simple_advance, original.simple_advance);
            assert_places_glyphs_as_shaped(&buffer, &shaped);
            let at_start = buffer.as_ptr();
            for glyph in original.placed() {
                buffer.push_placed(glyph);
            }
            assert_eq!(buffer.as_ptr(), at_start);
            assert_places_glyphs_as_shaped(&original, &shaped);
            shaped.extend_from_within(..);
            assert_places_glyphs_as_shaped(&buffer, &shaped);
        }
    }

    #[test]
    fn joining_simple_shapes_preserves_placement_and_cluster_offsets() {
        let run = plain_run();
        let shape = SharedShape::from_glyphs(GlyphBuffer::from_shaped(&run), 20.75, 0, 0.0, 0.0);
        let joined = GlyphBuffer::join_simple_shapes([&shape, &shape].into_iter(), 6).unwrap();
        let mut expected = run.clone();
        for mut glyph in run.iter().copied() {
            glyph.x += 20.75;
            glyph.cluster_start += 3;
            expected.push(glyph);
        }
        assert_places_glyphs_as_shaped(&joined, &expected);
        assert_eq!(joined.simple_advance, 41.5);
        let wider = SharedShape::from_glyphs(GlyphBuffer::from_shaped(&run), 21.0, 0, 0.0, 0.0);
        assert!(GlyphBuffer::join_simple_shapes([&wider, &shape].into_iter(), 6).is_none());
    }

    #[test]
    fn appending_at_the_end_of_a_run_keeps_placements_derived() {
        let first = plain_run();
        let second = plain_run();
        let mut buffer = GlyphBuffer::from_shaped(&first);
        let appended = GlyphBuffer::from_shaped(&second);
        let mut end = None;

        assert!(buffer.append_keeping_placements_derived(&mut end, &appended, 20.75, 3));
        assert!(buffer.append_keeping_placements_derived(&mut end, &appended, 41.5, 6));
        assert_eq!(buffer.simple_advance, 62.25);
        assert_eq!(buffer.painted_origins(ASCENT, 1.0), Some([0.0, 0.0, 54.25, 0.0]));
        assert!(buffer.placements.is_none());

        let mut by_placing_glyphs = GlyphBuffer::from_shaped(&first);
        for (x_offset, cluster_offset) in [(20.75, 3), (41.5, 6)] {
            for placed in appended.placed() {
                by_placing_glyphs.push_placed(PlacedGlyph {
                    x: placed.x + x_offset,
                    cluster_start: placed.cluster_start + cluster_offset,
                    ..placed
                });
            }
        }
        assert!(by_placing_glyphs.placements.is_some());
        let shaped: Vec<ShapedGlyph> = by_placing_glyphs.placed().map(ShapedGlyph::from).collect();
        assert_places_glyphs_as_shaped(&buffer, &shaped);
    }

    #[test]
    fn appending_anywhere_else_changes_nothing() {
        let appended = GlyphBuffer::from_shaped(&plain_run());
        let original = GlyphBuffer::from_shaped(&plain_run());
        let mut buffer = original.clone();
        let mut end = None;

        assert!(!buffer.append_keeping_placements_derived(&mut end, &appended, 21.0, 3));
        assert!(!buffer.append_keeping_placements_derived(&mut end, &appended, 20.75, 4));

        let mut other_baseline = appended.clone();
        other_baseline.shift_baseline(1.0);
        assert!(!buffer.append_keeping_placements_derived(&mut end, &other_baseline, 20.75, 3));

        let mut stored = appended.clone();
        stored.update_positions(|_, _, _| {});
        assert!(!buffer.append_keeping_placements_derived(&mut end, &stored, 20.75, 3));

        assert!(buffer == original);
        assert!(buffer.placements.is_none());

        let mut far_along = buffer.clone();
        far_along.truncate(0);
        let mut huge = plain_run();
        huge[0].glyph_width = MAX_EXACT_PEN_POSITION - 4.0;
        huge[1].x = MAX_EXACT_PEN_POSITION - 4.0;
        huge[2].x = MAX_EXACT_PEN_POSITION + 0.25;
        huge.truncate(1);
        let huge = GlyphBuffer::from_shaped(&huge);
        assert!(huge.placements.is_none());
        assert!(far_along.append_keeping_placements_derived(&mut end, &huge, 0.0, 0));
        assert!(!far_along.append_keeping_placements_derived(&mut end, &appended, MAX_EXACT_PEN_POSITION - 4.0, 1));
    }

    #[test]
    fn appending_must_keep_every_pen_position_exact() {
        let start = MAX_EXACT_PEN_POSITION - 1.0;
        let mut buffer = GlyphBuffer::from_shaped(&[left_to_right_glyph(0.0, start, 0)]);
        // The total advance is just 0.5px, but the first glyph would reach the limit along the way.
        let more = GlyphBuffer::from_shaped(&[left_to_right_glyph(0.0, 1.0, 0), left_to_right_glyph(1.0, -0.5, 1)]);
        assert!(buffer.placements.is_none() && more.placements.is_none());

        let mut end = None;
        assert!(!buffer.append_keeping_placements_derived(&mut end, &more, start, 1));
        assert_eq!(buffer.len(), 1);
        assert!(end.is_none());
    }

    #[test]
    fn appending_part_of_a_shaped_run_uses_only_the_remaining_glyphs() {
        let mut buffer = GlyphBuffer::from_shaped(&plain_run());
        let mut appended = buffer.clone();
        buffer.pop();
        appended.truncate(1);
        let mut end = None;
        assert!(buffer.append_keeping_placements_derived(&mut end, &appended, 12.75, 2));
        let pen = 12.75 + appended[0].advance;
        assert!(buffer.append_keeping_placements_derived(&mut end, &appended, pen, 3));
        assert_eq!(buffer.len(), 4);
    }

    #[test]
    fn appending_after_the_run_shrank_adds_up_where_it_ends_now() {
        let appended = GlyphBuffer::from_shaped(&plain_run());
        let mut buffer = GlyphBuffer::from_shaped(&plain_run());
        let mut end = None;
        assert!(buffer.append_keeping_placements_derived(&mut end, &appended, 20.75, 3));
        buffer.truncate(2);
        assert!(buffer.append_keeping_placements_derived(&mut end, &appended, 12.75, 2));
        assert_eq!(buffer.len(), 5);
    }

    #[test]
    fn runs_compare_by_where_they_place_glyphs_however_they_store_it() {
        let shaped = plain_run();
        let derived = GlyphBuffer::from_shaped(&shaped);
        let mut stored = derived.clone();
        stored.update_positions(|_, _, _| {});
        assert!(derived == stored);
        stored.update_positions(|_, x, _| *x += 1.0);
        assert!(derived != stored);
    }
}

#[cfg(test)]
mod shaping_cache_tests {
    use super::*;

    fn shape_with_glyph_count(glyph_count: usize) -> CachedShape {
        CachedShape {
            glyphs: GlyphBuffer::from_shaped(&vec![ShapedGlyph::default(); glyph_count]),
            width: glyph_count as f32,
            requires_context_for_breaks: false,
            trailing_whitespace_length_in_code_units: 0,
            trailing_whitespace_advance: 0.0,
            trailing_ascii_whitespace_advance: 0.0,
        }
    }

    fn key(font_id: u64, text: &[u16]) -> ShapeKey<'_> {
        ShapeKey {
            font_id,
            language: ShapingLanguage::default(),
            params: ShapeParams {
                text_type: TextType::Common,
                letter_spacing: 0.0,
                word_spacing: 0.0,
                joining_context: JoiningContext::default(),
                vertical_forms: false,
            },
            text,
        }
    }

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn repeated_lookups_shape_once() {
        let cache = ShapingCache::default();
        let text = utf16("word");
        let mut shape_calls = 0;
        for _ in 0..3 {
            let shape = cache.shape_for(key(1, &text), || {
                shape_calls += 1;
                shape_with_glyph_count(4)
            });
            assert_eq!(shape.glyphs.len(), 4);
        }
        assert_eq!(shape_calls, 1);
    }

    #[test]
    fn threads_share_shapes() {
        let cache = ShapingCache::default();
        let text = utf16("word");
        let shape = cache.shape_for(key(1, &text), || shape_with_glyph_count(4));
        let shape_on_other_thread =
            std::thread::scope(|scope| scope.spawn(|| cache.shape_for(key(1, &text), || unreachable!())).join());
        assert!(Arc::ptr_eq(&shape, &shape_on_other_thread.unwrap()));
    }

    #[test]
    fn a_text_shapes_separately_for_everything_its_shape_depends_on() {
        let cache = ShapingCache::default();
        let text = utf16("fi");
        let plain = key(1, &text);
        let mut keys = [plain; 8];
        keys[1].font_id = 2;
        keys[2].language = ShapingLanguage(0x10);
        keys[3].params.text_type = TextType::Ltr;
        keys[4].params.letter_spacing = 2.0;
        keys[5].params.word_spacing = 2.0;
        keys[6].params.vertical_forms = true;
        // NB: Every distinct bit pattern has a shape of its own.
        keys[7].params.letter_spacing = -0.0;
        for (index, key) in keys.iter().enumerate() {
            cache.shape_for(*key, || shape_with_glyph_count(index + 1));
        }
        for (index, key) in keys.iter().enumerate() {
            assert_eq!(cache.shape_for(*key, || unreachable!()).glyphs.len(), index + 1);
        }
    }

    #[test]
    fn clearing_lets_go_of_all_shapes() {
        let cache = ShapingCache::default();
        let texts: Vec<Vec<u16>> = (0..100).map(|index| utf16(&format!("text-{index}"))).collect();
        let shapes: Vec<_> = texts
            .iter()
            .map(|text| cache.shape_for(key(1, text), || shape_with_glyph_count(1)))
            .collect();
        cache.clear();
        assert!(shapes.iter().all(|shape| Arc::strong_count(shape) == 1));
    }

    fn counted_bytes(shard: &ShapeCacheShard) -> usize {
        shard.entries.iter().map(ShapeCacheEntry::size_in_bytes).sum()
    }

    #[test]
    fn median_tick_is_the_lower_middle_one() {
        assert_eq!(median_tick([].into_iter()), None);
        assert_eq!(median_tick([7].into_iter()), Some(7));
        assert_eq!(median_tick([9, 3].into_iter()), Some(3));
        assert_eq!(median_tick([4, 1, 3, 2].into_iter()), Some(2));
    }

    /// Looks `text` up in `shard` as `ShapingCache::shape_for()` does, and returns whether it had to be shaped.
    fn use_text(
        shard: &mut ShapeCacheShard,
        hasher: &foldhash::fast::RandomState,
        text: &[u16],
        glyph_count: usize,
    ) -> bool {
        let key = key(1, text);
        let hash = key.hash(hasher);
        if shard.find(hash, &key).is_some() {
            return false;
        }
        shard.insert(hash, &key, Arc::new(shape_with_glyph_count(glyph_count)), hasher);
        true
    }

    #[test]
    fn overflowing_the_byte_budget_evicts_the_least_recently_used_half_of_the_texts() {
        let mut shard = ShapeCacheShard::default();
        let hasher = foldhash::fast::RandomState::default();
        let glyph_count = 1000;
        assert!(use_text(&mut shard, &hasher, &utf16("text-000"), glyph_count));
        let text_bytes = shard.bytes;
        let text_count = MAX_SHAPE_CACHE_BYTES_PER_SHARD / text_bytes;
        let texts: Vec<Vec<u16>> = (0..text_count)
            .map(|index| utf16(&format!("text-{index:03}")))
            .collect();
        for text in &texts[1..] {
            assert!(use_text(&mut shard, &hasher, text, glyph_count));
        }
        assert_eq!(shard.bytes, text_count * text_bytes);
        assert_eq!(shard.bytes, counted_bytes(&shard));

        assert!(!use_text(&mut shard, &hasher, &texts[0], glyph_count));
        assert!(use_text(&mut shard, &hasher, &utf16("one-more"), glyph_count));
        assert!(shard.bytes <= MAX_SHAPE_CACHE_BYTES_PER_SHARD / 2 + text_bytes);
        assert_eq!(shard.bytes, counted_bytes(&shard));
        assert!(!use_text(&mut shard, &hasher, &texts[0], glyph_count));
        assert!(!use_text(&mut shard, &hasher, &texts[text_count - 1], glyph_count));
        assert!(!use_text(&mut shard, &hasher, &utf16("one-more"), glyph_count));
        assert!(use_text(&mut shard, &hasher, &texts[1], glyph_count));
    }

    #[test]
    fn a_text_over_the_byte_budget_by_itself_is_not_kept_and_evicts_nothing() {
        let mut shard = ShapeCacheShard::default();
        let hasher = foldhash::fast::RandomState::default();
        let glyph_count = MAX_SHAPE_CACHE_BYTES_PER_SHARD / size_of::<DrawGlyph>() + 1;
        use_text(&mut shard, &hasher, &utf16("older"), 1);
        assert!(use_text(&mut shard, &hasher, &utf16("huge"), glyph_count));
        assert_eq!(shard.bytes, counted_bytes(&shard));
        assert!(!use_text(&mut shard, &hasher, &utf16("older"), 1));
        assert!(use_text(&mut shard, &hasher, &utf16("huge"), glyph_count));
    }
}
