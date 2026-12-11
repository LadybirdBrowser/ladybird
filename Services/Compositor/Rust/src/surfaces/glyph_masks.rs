/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The glyph masks that the GPU painter draws glyph runs with.
//!
//! The GPU draws a glyph of a run from a mask: one byte of coverage per pixel, which it blends with the color of the
//! run at whole pixels. The host makes the masks. On Linux, FreeType renders the outline of each glyph, and the host
//! adjusts its coverage by the luminance class of the color. On macOS, CoreGraphics draws each glyph alone in black,
//! and the host adjusts its coverage by a class of the color; FreeType renders the fonts that come from fontconfig, as
//! on Linux. On Windows, DirectWrite renders each glyph alone, and the host adjusts its coverage by the luminance class
//! of the color; FreeType renders the fonts of tests. One atlas of the renderer holds the masks of the whole
//! Compositor.
//!
//! For LCD text, the host makes masks of three coverages per pixel, one for each part of the pixel, which a second
//! atlas holds, see `AtlasFormat::LcdMask`. For fonts with glyphs in color, as emoji, the host draws each glyph alone,
//! and a third atlas holds its pixels in premultiplied BGRA, see `AtlasFormat::Color`.
//! The host makes such masks upright only: under a matrix that turns, skews or flips, the painter draws the masks of
//! the scales of the matrix along the axes of the run as images under the rest of the matrix. A text shadow of such
//! glyphs takes the alpha of their masks, which the atlas of coverage holds.
//!
//! The rules of the masks:
//!
//! 1. The cache maps the position of a glyph as `x * scale_x + (origin_x * scale_x + translate_x)`, where the origin is
//!    where the run is drawn. The order of the float operations matters at the edges between pixels.
//! 2. Along x, the cache adds 1/8 to the device position and takes the whole pixel below the result. The fraction above
//!    it picks one of four masks, one for each quarter of a pixel; a fraction on the edge of a quarter takes the higher
//!    quarter. Along y, the cache adds 1/2 and takes the whole pixel below. This holds at negative positions too.
//! 3. A mask depends on the strike (the typeface, the size and style of the font, the scale of the matrix, and the text
//!    contrast and gamma of the surface), on the glyph, on the quarter of a pixel, and on the color. With FreeType, it
//!    depends on the color only through a luminance class: the host keeps the top 3 bits of each channel, and the class
//!    is the top 3 bits of the luminance of those. With CoreText, it depends on the color through that class where the
//!    glyphs are not smoothed, and else through the top 2 bits of each channel, which give one of 4 classes. The alpha
//!    of the color does not change it.
//! 4. The painter draws the glyphs of text that is larger than 256 pixels on the device as paths, which no mask stands
//!    for.
//! 5. Nothing is drawn of a run of more than 2^21 glyphs.
//! 6. Under a matrix that turns, skews or flips, without perspective, the cache maps the position of a glyph through
//!    the whole matrix, and adds 1/8 on both axes: a mask depends on the quarter of a pixel along x and along y, and on
//!    the linear part of the matrix, which takes the place of its scale in the strike. Where the matrix turns by a
//!    multiple of 90 degrees, only the axis that the text runs along has quarters, and the cache adds 1/2 along the
//!    other, as along y in rule 2. On macOS, the same holds wherever the matrix keeps the baseline of page text
//!    horizontal or vertical, as under a skew along x. The masks of such a strike change with any change of the angle,
//!    so an animation makes new masks in each frame.
//! 7. The cache places the glyphs of LCD text as those of gray text. LCD masks depend on the color through the top 3
//!    bits of each channel, each of which sets the coverage of its part of the pixel, and through the alpha, which the
//!    host applies to the coverage in whole steps of 1/32.
//! 8. The text of a 2D canvas is not snapped to the baseline: under an upright matrix, the cache adds 1/8 along y as
//!    along x, and a mask depends on the quarter of a pixel along both axes. So a glyph can need four times as many
//!    masks.

use crate::raster_host::{
    FfiCanvasState, FfiGlyphMaskRequest, FfiGlyphRun, FfiGlyphRunFont, FfiRasterHost, GlyphMaskColorKey,
    GlyphMaskFormat, GlyphRunDrawing, PaintingResources, STRIKE_WORDS,
};
use crate::surfaces::gpu_composition::counters;
use ak::FastHasher;
use compositor_renderer::{Atlas, AtlasFormat, AtlasLocation, AtlasRegion, Renderer, Texture};
use libgfx_rust::{Color, FloatPoint, GlyphRunOrientation, IntRect};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::hash::BuildHasherDefault;
use std::ops::Range;
use std::time::{Duration, Instant};

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

/// The page budget of each atlas. Pages above 16 MiB can cause an eviction.
pub const ATLAS_BUDGET_BYTES: u64 = 16 << 20;

/// Start eviction at three quarters of the mask budget to leave room for more runs.
const ATLAS_EVICTION_TRIGGER_BYTES: u64 = ATLAS_BUDGET_BYTES * 3 / 4;

/// Keep at most half the mask budget after eviction to leave room before the next one.
const ATLAS_EVICTION_TARGET_BYTES: u64 = ATLAS_BUDGET_BYTES / 2;

/// Start dropping unused run fonts above 4096 to limit the cost of fonts at many scales.
const MOST_RUN_FONTS: usize = 4096;

/// A mask that is larger on a side is not kept, and the runs that draw its glyph fall back.
const LARGEST_MASK_SIDE: i32 = 1024;

/// The size of a glyph of a glyph run command: its x and y as f32, then its id as u32.
pub const GLYPH_RECORD_SIZE: usize = 12;

pub const MOST_GLYPHS_OF_A_RUN: usize = 1 << 21;

/// The key holds a 16-bit glyph ID, two bits per axis for quarter pixels, 24 bits for color and 19 for the strike. The
/// high bit selects color-mask alpha.
const QUARTER_X_SHIFT: u32 = 16;
const QUARTER_Y_SHIFT: u32 = 18;
const COLOR_SHIFT: u32 = 20;
const STRIKE_SHIFT: u32 = 44;
const STRIKE_COUNT: u32 = 1 << (63 - STRIKE_SHIFT);
const ALPHA_OF_COLOR: u64 = 1 << 63;

/// The most masks of strikes of matrices that turn, skew or flip that the cache makes in one frame, see rule 6.
const MOST_TRANSFORMED_MASKS_PER_FRAME: u32 = 512;
const PAGE_MASK_BATCH_SIZE: usize = 32;

/// The strikes of such matrices that no run drew for this many frames are dropped with their masks.
const TRANSFORMED_STRIKE_FRAMES: u64 = 30;

/// Why the GPU does not draw a glyph run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunFallback {
    /// The run is not drawn from masks of coverage, or the host does not hold its font.
    Drawing(GlyphRunDrawing),
    /// A glyph has no mask that the atlas can hold, or lies too far away.
    Mask,
    /// The masks of the run would take more than the masks of such strikes may take in a frame, see rule 6.
    TransformedMaskBudget,
}

/// The canvas matrix of a run that turns, skews or flips, without perspective: x' = a x + c y + e and y' = b x + d y + f.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunMatrix {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl RunMatrix {
    /// The quarter turn sets an initially horizontal run along a vertical line, about the top-left corner of its rect.
    pub fn of_orientation(rect: IntRect, orientation: GlyphRunOrientation) -> Option<Self> {
        let (x, y) = (rect.x as f32, rect.y as f32);
        match orientation {
            GlyphRunOrientation::Horizontal => None,
            // The run starts at the bottom-left corner and runs up, with the tops of its glyphs to the left.
            GlyphRunOrientation::VerticalCounterclockwise => Some(Self {
                a: 0.0,
                b: -1.0,
                c: 1.0,
                d: 0.0,
                e: x - y,
                f: y + x + rect.height as f32,
            }),
            // The run starts at the top-right corner and runs down, with the tops of its glyphs to the right.
            GlyphRunOrientation::Vertical => Some(Self {
                a: 0.0,
                b: 1.0,
                c: -1.0,
                d: 0.0,
                e: x + y + rect.width as f32,
                f: y - x,
            }),
        }
    }

    pub fn after(&self, first: &Self) -> Self {
        Self {
            a: self.a * first.a + self.c * first.b,
            b: self.b * first.a + self.d * first.b,
            c: self.a * first.c + self.c * first.d,
            d: self.b * first.c + self.d * first.d,
            e: self.a * first.e + self.c * first.f + self.e,
            f: self.b * first.e + self.d * first.f + self.f,
        }
    }

    /// Which axes get quarters of a pixel, for text that is snapped to its baseline or not, see rule 6.
    fn subpixel_axes(&self, snaps_baseline: bool) -> (bool, bool) {
        // On macOS, the baseline stays on whole pixels wherever the matrix keeps it horizontal or vertical.
        let snaps_any_baseline = snaps_baseline && cfg!(target_os = "macos");
        if self.b == 0.0 && (self.c == 0.0 || snaps_any_baseline) {
            (true, false)
        } else if self.a == 0.0 && (self.d == 0.0 || snaps_any_baseline) {
            (false, true)
        } else {
            (true, true)
        }
    }
}

pub struct RunToPlace<'a> {
    pub glyphs: &'a [u8],
    pub scale: f32,
    pub translation: FloatPoint,
    pub color: Color,
    pub state: &'a FfiCanvasState,
    /// The matrix where it turns, skews or flips, which takes the place of that of `state`.
    pub matrix: Option<RunMatrix>,
    /// For a shadow, which blurs coverage: a glyph in color has a mask of its alpha in the atlas of coverage.
    pub alpha_of_color: bool,
    /// Page glyphs snap to whole pixels across the baseline. Canvas glyphs take quarters of a pixel along both axes.
    pub snaps_baseline: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PlacedMask {
    pub location: AtlasLocation,
    pub x: i32,
    pub y: i32,
    pub format: GlyphMaskFormat,
}

#[derive(Clone, Copy)]
struct RunFont {
    drawing: GlyphRunDrawing,
    mask_format: GlyphMaskFormat,
    ascent: f32,
    mask_color_key: GlyphMaskColorKey,
    strike: u32,
    transformed: bool,
    last_frame: u64,
}

impl RunFont {
    fn expires_at_frame_end(&self, frame: u64) -> bool {
        self.transformed && frame.saturating_sub(self.last_frame) >= TRANSFORMED_STRIKE_FRAMES
    }
}

/// Font IDs belong to a context and a kind of resources, and stay with one font while the context uses it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RunFontKey {
    context_id: u64,
    resources: PaintingResources,
    font_id: u64,
    scale: u32,
    font_smoothing: u8,
    matrix_scale_x: u32,
    matrix_scale_y: u32,
    matrix_skew_x: u32,
    matrix_skew_y: u32,
    draws_lcd_text: bool,
    asks_for_lcd_masks: bool,
    canvas_text: bool,
}

struct Strike {
    index: u32,
    users: u32,
}

#[derive(Clone, Copy)]
struct GlyphMask {
    location: AtlasLocation,
    left: i32,
    top: i32,
    format: GlyphMaskFormat,
}

enum GlyphSlot {
    Empty,
    Mask {
        mask: GlyphMask,
        region: AtlasRegion,
    },
    /// No mask could be made, or it is too large: runs with the glyph fall back.
    Unusable,
    /// Asked of the host during the current run, by the index of the request.
    Requested(u32),
}

enum MaskOfGlyph {
    Ready(GlyphMask),
    Requested(u32),
}

struct RunGlyph {
    x: i32,
    y: i32,
    mask: MaskOfGlyph,
}

#[derive(Default)]
struct MadeMasks {
    /// By request: the rect next to the pixel of the glyph, and the bytes of the mask in `bytes`, with as many bytes
    /// per pixel as the format has, or one for gray coverage.
    masks: Vec<Option<(IntRect, Range<usize>)>>,
    bytes: Vec<u8>,
    widened: Vec<u8>,
}

counters! {
#[derive(Clone, Copy)]
pub struct GlyphCounters {
    pub runs: u64,
    pub lcd_runs: u64,
    pub glyphs: u64,
    pub hits: u64,
    pub misses: u64,
    pub empty: u64,
    pub uploads: u64,
    pub upload_bytes: u64,
    /// In the host, making masks, and putting them into the atlas.
    pub making: Duration,
    pub uploading: Duration,
    pub evictions: u64,
    pub unused_run_fonts_evicted: u64,
    pub forgotten_strikes: u64,
    pub forgotten_masks: u64,
    pub transformed_runs: u64,
    pub transformed_misses: u64,
    pub transformed_over_budget: u64,
    pub transformed_strikes_dropped: u64,
}
}

pub struct GlyphCache {
    atlas: Atlas,
    lcd_atlas: Atlas,
    color_atlas: Atlas,
    run_fonts: HashMap<RunFontKey, RunFont, BuildHasherDefault<FastHasher>>,
    strikes: HashMap<[u32; STRIKE_WORDS], Strike, BuildHasherDefault<FastHasher>>,
    next_strike: u32,
    free_strike_indices: Vec<u32>,
    glyphs: FastMap<u64, GlyphSlot>,
    counters: GlyphCounters,
    /// A placed mask becomes invalid when the atlas generation changes.
    evictions: u64,
    frame: u64,
    transformed_masks_in_frame: u32,
    run_glyphs: Vec<RunGlyph>,
    requests: Vec<FfiGlyphMaskRequest>,
    request_keys: Vec<u64>,
    made: MadeMasks,
    made_masks: Vec<Option<GlyphMask>>,
}

impl GlyphCache {
    pub fn new(renderer: &Renderer) -> Self {
        Self {
            atlas: renderer.create_atlas(AtlasFormat::Mask),
            lcd_atlas: renderer.create_atlas(AtlasFormat::LcdMask),
            color_atlas: renderer.create_atlas(AtlasFormat::Color),
            run_fonts: HashMap::default(),
            strikes: HashMap::default(),
            next_strike: 0,
            free_strike_indices: Vec::new(),
            glyphs: FastMap::default(),
            counters: GlyphCounters::default(),
            evictions: 0,
            frame: 0,
            transformed_masks_in_frame: 0,
            run_glyphs: Vec::new(),
            requests: Vec::new(),
            request_keys: Vec::new(),
            made: MadeMasks::default(),
            made_masks: Vec::new(),
        }
    }

    pub fn page_textures(&self) -> impl Iterator<Item = ((usize, usize), &Texture)> {
        self.atlases().into_iter().enumerate().flat_map(|(atlas, pages)| {
            pages
                .page_textures()
                .enumerate()
                .map(move |(page, texture)| ((atlas, page), texture))
        })
    }

    pub fn replace_page(&mut self, renderer: &mut Renderer, (atlas, page): (usize, usize), texture: Texture) {
        let atlases = [&mut self.atlas, &mut self.lcd_atlas, &mut self.color_atlas];
        renderer.replace_atlas_page(atlases[atlas], page, texture);
    }

    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    pub fn atlas_of(&self, format: GlyphMaskFormat) -> &Atlas {
        match format {
            GlyphMaskFormat::Coverage => &self.atlas,
            GlyphMaskFormat::Lcd => &self.lcd_atlas,
            GlyphMaskFormat::Color => &self.color_atlas,
        }
    }

    pub fn take_counters(&mut self) -> GlyphCounters {
        std::mem::take(&mut self.counters)
    }

    /// The atlases in GlyphMaskFormat order.
    fn atlases(&self) -> [&Atlas; 3] {
        [&self.atlas, &self.lcd_atlas, &self.color_atlas]
    }

    pub fn usage(&self) -> (usize, u64, u64, usize, usize, usize, u32) {
        let atlases = self.atlases();
        let (bytes, used) = atlases
            .iter()
            .map(|atlas| atlas_bytes(atlas))
            .fold((0, 0), |(bytes, used), (more, more_used)| {
                (bytes + more, used + more_used)
            });
        (
            atlases.iter().map(|atlas| atlas.page_count()).sum(),
            bytes,
            used,
            self.glyphs.len(),
            self.run_fonts.len(),
            self.strikes.len(),
            self.next_strike,
        )
    }

    pub fn needs_unused_eviction(&self) -> bool {
        let usage = self.atlases().map(atlas_bytes);
        usage
            .iter()
            .any(|&(pages, used)| pages > ATLAS_BUDGET_BYTES || used > ATLAS_EVICTION_TRIGGER_BYTES)
            && usage.iter().any(|&(_, used)| used > ATLAS_EVICTION_TARGET_BYTES)
            && self.run_fonts.values().any(|font| font.last_frame < self.frame)
    }

    /// Draws that read the atlases must run first.
    pub fn evict_unused(&mut self) {
        let atlases = self.atlases();
        let mut used = atlases.map(|atlas| atlas_bytes(atlas).1);
        let texel_bytes = atlases.map(|atlas| atlas_texel_bytes(atlas.format()));
        // Count each strike's bytes once. Its masks go only when its last user goes.
        let mut strikes: FastMap<_, _> = self
            .strikes
            .values()
            .map(|strike| (strike.index, (strike.users, [0; 3])))
            .collect();
        for (&key, slot) in &self.glyphs {
            if let GlyphSlot::Mask { mask, .. } = slot
                && let Some((_, bytes)) = strikes.get_mut(&strike_index(key))
            {
                let atlas = mask.format as usize;
                let rect = mask.location.rect;
                bytes[atlas] += rect.width as u64 * rect.height as u64 * texel_bytes[atlas];
            }
        }
        let evicted = self
            .unused_run_fonts()
            .into_iter()
            .take_while(|(_, font)| {
                if used.iter().all(|&bytes| bytes <= ATLAS_EVICTION_TARGET_BYTES) {
                    return false;
                }
                if font.drawing == GlyphRunDrawing::Masks
                    && let Some((users, bytes)) = strikes.get_mut(&font.strike)
                {
                    *users = users.saturating_sub(1);
                    if *users == 0 {
                        for (used, &bytes) in used.iter_mut().zip(bytes.iter()) {
                            *used = used.saturating_sub(bytes);
                        }
                    }
                }
                true
            })
            .map(|(key, _)| key);
        self.evict_run_fonts(evicted);
    }

    pub fn needs_eviction(&self) -> bool {
        self.no_strike_index_left()
            || self
                .atlases()
                .map(atlas_bytes)
                .iter()
                .any(|&(pages, used)| pages > ATLAS_BUDGET_BYTES && used > ATLAS_EVICTION_TRIGGER_BYTES)
    }

    fn no_strike_index_left(&self) -> bool {
        self.free_strike_indices.is_empty() && self.next_strike >= STRIKE_COUNT
    }

    pub fn evict(&mut self, renderer: &Renderer) {
        self.atlas = renderer.create_atlas(AtlasFormat::Mask);
        self.lcd_atlas = renderer.create_atlas(AtlasFormat::LcdMask);
        self.color_atlas = renderer.create_atlas(AtlasFormat::Color);
        self.glyphs.clear();
        if self.no_strike_index_left() {
            self.run_fonts.clear();
            self.strikes.clear();
            self.free_strike_indices.clear();
            self.next_strike = 0;
        }
        self.counters.evictions += 1;
        self.evictions += 1;
    }

    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    /// Places the masks of the glyphs of a run, and has the host make those that are missing. Writes the masks that
    /// fall within the clip in part to `placed`. Answers false where the run draws nothing. A run that asks for LCD
    /// masks gets them where the font draws LCD text.
    pub fn place(
        &mut self,
        renderer: &mut Renderer,
        host: &FfiRasterHost,
        request: &FfiGlyphRun,
        run: &RunToPlace<'_>,
        placed: &mut Vec<PlacedMask>,
        page: bool,
    ) -> Result<bool, RunFallback> {
        let font = self.run_font(host, request, run.state.draws_lcd_text)?;
        match font.drawing {
            GlyphRunDrawing::Masks => {}
            GlyphRunDrawing::Nothing => return Ok(false),
            drawing => return Err(RunFallback::Drawing(drawing)),
        }
        self.counters.runs += 1;
        self.counters.lcd_runs += u64::from(font.mask_format == GlyphMaskFormat::Lcd);
        let transformed = run.matrix.is_some();
        self.counters.transformed_runs += u64::from(transformed);
        let alpha_of_color = run.alpha_of_color && font.mask_format == GlyphMaskFormat::Color;
        let result = self.look_up(run, font, alpha_of_color).and_then(|()| {
            if transformed {
                let masks = self.transformed_masks_in_frame + self.requests.len() as u32;
                if !page && masks > MOST_TRANSFORMED_MASKS_PER_FRAME {
                    self.counters.transformed_over_budget += 1;
                    return Err(RunFallback::TransformedMaskBudget);
                }
                if !page {
                    self.transformed_masks_in_frame = masks;
                }
                self.counters.transformed_misses += self.requests.len() as u64;
            }
            self.make_requested(renderer, host, request, run.color, font, (alpha_of_color, page))
        });
        if let Err(fallback) = result {
            self.abandon_requests();
            return Err(fallback);
        }
        let clip = run.state.device_clip;
        for glyph in &self.run_glyphs {
            let mask = match glyph.mask {
                MaskOfGlyph::Ready(mask) => mask,
                MaskOfGlyph::Requested(index) => match self.made_masks[index as usize] {
                    Some(mask) => mask,
                    None => continue,
                },
            };
            let rect = IntRect::new(
                glyph.x + mask.left,
                glyph.y + mask.top,
                mask.location.rect.width,
                mask.location.rect.height,
            );
            if rect.intersected(clip).is_empty() {
                continue;
            }
            placed.push(PlacedMask {
                location: mask.location,
                x: rect.x,
                y: rect.y,
                format: mask.format,
            });
        }
        Ok(true)
    }

    fn run_font(
        &mut self,
        host: &FfiRasterHost,
        request: &FfiGlyphRun,
        draws_lcd_text: bool,
    ) -> Result<RunFont, RunFallback> {
        let key = RunFontKey {
            context_id: request.context_id,
            resources: request.resources,
            font_id: request.font_id,
            scale: request.scale.to_bits(),
            font_smoothing: request.font_smoothing,
            matrix_scale_x: request.matrix_scale_x.to_bits(),
            matrix_scale_y: request.matrix_scale_y.to_bits(),
            matrix_skew_x: request.matrix_skew_x.to_bits(),
            matrix_skew_y: request.matrix_skew_y.to_bits(),
            draws_lcd_text,
            asks_for_lcd_masks: request.lcd,
            canvas_text: request.canvas_text,
        };
        if let Some(font) = self.run_fonts.get_mut(&key) {
            font.last_frame = self.frame;
            return Ok(*font);
        }
        let mut answer = FfiGlyphRunFont::default();
        // SAFETY: The host outlives the cache, reads the run during the call, and writes the answer.
        unsafe { (host.glyph_run_font)(host.host, request, &raw mut answer) };
        let upright = request.matrix_skew_x == 0.0
            && request.matrix_skew_y == 0.0
            && request.matrix_scale_x > 0.0
            && request.matrix_scale_y > 0.0;
        let mut font = RunFont {
            drawing: answer.drawing,
            mask_format: answer.mask_format,
            ascent: answer.ascent,
            mask_color_key: answer.mask_color_key,
            strike: 0,
            transformed: !upright,
            last_frame: self.frame,
        };
        if font.drawing == GlyphRunDrawing::Masks {
            font.strike = match self.strikes.get_mut(&answer.strike) {
                Some(strike) => {
                    strike.users += 1;
                    strike.index
                }
                None => {
                    let index = if let Some(index) = self.free_strike_indices.pop() {
                        index
                    } else if self.next_strike < STRIKE_COUNT {
                        let index = self.next_strike;
                        self.next_strike += 1;
                        index
                    } else {
                        // A page paint can take the last index before it ends.
                        return Err(RunFallback::Mask);
                    };
                    self.strikes.insert(answer.strike, Strike { index, users: 1 });
                    index
                }
            };
        }
        // The host can provide a missing font on a later call, so the miss is not cached.
        if font.drawing != GlyphRunDrawing::UnknownFont {
            self.run_fonts.insert(key, font);
        }
        Ok(font)
    }

    fn look_up(&mut self, run: &RunToPlace<'_>, font: RunFont, alpha_of_color: bool) -> Result<(), RunFallback> {
        self.run_glyphs.clear();
        self.requests.clear();
        self.request_keys.clear();
        let state = run.state;
        let matrix = run.matrix.unwrap_or(RunMatrix {
            a: state.scale_x,
            b: 0.0,
            c: 0.0,
            d: state.scale_y,
            e: state.translate_x,
            f: state.translate_y,
        });
        // The run origin is added to the translation first because regrouping the sum can change pixel rounding.
        let (origin_x, origin_y) = match run.matrix {
            None => (
                run.translation.x * matrix.a + matrix.e,
                run.translation.y * matrix.d + matrix.f,
            ),
            Some(m) => (
                run.translation.x * m.a + (run.translation.y * m.c + m.e),
                run.translation.x * m.b + (run.translation.y * m.d + m.f),
            ),
        };
        let (subpixel_x, subpixel_y) = match run.matrix {
            None => (true, !run.snaps_baseline),
            Some(m) => m.subpixel_axes(run.snaps_baseline),
        };
        let shift = |subpixel: bool| if subpixel { 0.125 } else { 0.5 };
        let color = color_key(run.color, &font);
        let mut base_key = u64::from(font.strike) << STRIKE_SHIFT | u64::from(color) << COLOR_SHIFT;
        if alpha_of_color {
            base_key |= ALPHA_OF_COLOR;
        }
        for record in run.glyphs.as_chunks::<GLYPH_RECORD_SIZE>().0 {
            let (words, _) = record.as_chunks::<4>();
            let x = f32::from_ne_bytes(words[0]);
            let y = f32::from_ne_bytes(words[1]);
            let glyph_id = u32::from_ne_bytes(words[2]) as u16;
            self.counters.glyphs += 1;
            let position_x = x * run.scale;
            let position_y = (y + font.ascent) * run.scale;
            let (device_x, device_y) = match run.matrix {
                None => (position_x * matrix.a + origin_x, position_y * matrix.d + origin_y),
                Some(m) => (
                    position_x * m.a + (position_y * m.c + origin_x),
                    position_x * m.b + (position_y * m.d + origin_y),
                ),
            };
            let shifted_x = device_x + shift(subpixel_x);
            let shifted_y = device_y + shift(subpixel_y);
            let pixel_x = shifted_x.floor();
            let pixel_y = shifted_y.floor();
            if !(pixel_x.abs() < 1e8 && pixel_y.abs() < 1e8) {
                return Err(RunFallback::Mask);
            }
            let quarter = |subpixel: bool, shifted: f32, pixel: f32| {
                if subpixel {
                    ((shifted - pixel) * 4.0).floor().clamp(0.0, 3.0) as u8
                } else {
                    0
                }
            };
            let quarter_x = quarter(subpixel_x, shifted_x, pixel_x);
            let quarter_y = quarter(subpixel_y, shifted_y, pixel_y);
            let key = base_key
                | u64::from(quarter_x) << QUARTER_X_SHIFT
                | u64::from(quarter_y) << QUARTER_Y_SHIFT
                | u64::from(glyph_id);
            let mask = match self.glyphs.entry(key) {
                Entry::Occupied(slot) => match slot.get() {
                    GlyphSlot::Empty => {
                        self.counters.hits += 1;
                        continue;
                    }
                    GlyphSlot::Unusable => return Err(RunFallback::Mask),
                    GlyphSlot::Mask { mask, .. } => {
                        self.counters.hits += 1;
                        MaskOfGlyph::Ready(*mask)
                    }
                    GlyphSlot::Requested(index) => {
                        self.counters.hits += 1;
                        MaskOfGlyph::Requested(*index)
                    }
                },
                Entry::Vacant(slot) => {
                    let index = self.requests.len() as u32;
                    slot.insert(GlyphSlot::Requested(index));
                    self.requests.push(FfiGlyphMaskRequest {
                        glyph_id,
                        subpixel_x: quarter_x,
                        subpixel_y: quarter_y,
                    });
                    self.request_keys.push(key);
                    MaskOfGlyph::Requested(index)
                }
            };
            self.run_glyphs.push(RunGlyph {
                x: pixel_x as i32,
                y: pixel_y as i32,
                mask,
            });
        }
        Ok(())
    }

    /// Has the host make the masks that the run requested, and puts them into the atlas. With `alpha_of_color`, the
    /// alpha of masks in color goes into the atlas of coverage.
    fn make_requested(
        &mut self,
        renderer: &mut Renderer,
        host: &FfiRasterHost,
        request: &FfiGlyphRun,
        color: Color,
        font: RunFont,
        (alpha_of_color, page): (bool, bool),
    ) -> Result<(), RunFallback> {
        self.made_masks.clear();
        if self.requests.is_empty() {
            return Ok(());
        }
        let format = font.mask_format;
        let request = FfiGlyphRun {
            lcd: format == GlyphMaskFormat::Lcd,
            ..*request
        };
        self.counters.misses += self.requests.len() as u64;
        let batch_size = if page {
            PAGE_MASK_BATCH_SIZE
        } else {
            self.requests.len()
        };
        let color = mask_color(color, &font);
        let mut result = Ok(());
        for start in (0..self.requests.len()).step_by(batch_size) {
            let end = (start + batch_size).min(self.requests.len());
            let batch = start..end;
            let time = Instant::now();
            make_masks(host, &request, color, &self.requests[batch.clone()], &mut self.made);
            self.counters.making += time.elapsed();
            let stored = self.store_masks(renderer, font, alpha_of_color, batch);
            result = result.and(stored);
        }
        self.request_keys.clear();
        result
    }

    fn store_masks(
        &mut self,
        renderer: &mut Renderer,
        font: RunFont,
        alpha_of_color: bool,
        batch: std::ops::Range<usize>,
    ) -> Result<(), RunFallback> {
        let start = Instant::now();
        let mut result = Ok(());
        let format = font.mask_format;
        let stored = if alpha_of_color {
            GlyphMaskFormat::Coverage
        } else {
            format
        };
        let atlas = match stored {
            GlyphMaskFormat::Coverage => &mut self.atlas,
            GlyphMaskFormat::Lcd => &mut self.lcd_atlas,
            GlyphMaskFormat::Color => &mut self.color_atlas,
        };
        for (index, key) in self.request_keys[batch].iter().enumerate() {
            let made = self.made.masks.get(index).cloned().flatten();
            let (slot, mask) = match made {
                Some((rect, _)) if rect.width == 0 || rect.height == 0 => {
                    self.counters.empty += 1;
                    (GlyphSlot::Empty, None)
                }
                Some((rect, bytes)) if rect.width <= LARGEST_MASK_SIDE && rect.height <= LARGEST_MASK_SIDE => {
                    let pixels = rect.width as usize * rect.height as usize;
                    let bytes = match (format, bytes.len() / pixels) {
                        // Masks in color hold premultiplied BGRA.
                        (GlyphMaskFormat::Color, 4) if alpha_of_color => {
                            self.made.widened.clear();
                            self.made
                                .widened
                                .extend(self.made.bytes[bytes].as_chunks::<4>().0.iter().map(|pixel| pixel[3]));
                            &self.made.widened
                        }
                        (GlyphMaskFormat::Coverage, 1) | (GlyphMaskFormat::Lcd, 3) | (GlyphMaskFormat::Color, 4) => {
                            &self.made.bytes[bytes]
                        }
                        // Gray coverage stands for an LCD mask with the same coverage in each part.
                        (GlyphMaskFormat::Lcd, 1) => {
                            self.made.widened.clear();
                            self.made
                                .widened
                                .extend(self.made.bytes[bytes].iter().flat_map(|value| [*value; 3]));
                            &self.made.widened
                        }
                        _ => {
                            result = Err(RunFallback::Mask);
                            self.glyphs.insert(*key, GlyphSlot::Unusable);
                            self.made_masks.push(None);
                            continue;
                        }
                    };
                    match renderer.allocate_in_atlas(atlas, rect.width as u32, rect.height as u32) {
                        Some(region) => {
                            let stride = rect.width as usize * atlas.format().bytes_per_texel();
                            if !renderer.upload_to_atlas(atlas, &region, bytes, stride) {
                                atlas.free(region);
                                result = Err(RunFallback::Mask);
                                self.glyphs.insert(*key, GlyphSlot::Unusable);
                                self.made_masks.push(None);
                                continue;
                            }
                            self.counters.uploads += 1;
                            self.counters.upload_bytes += bytes.len() as u64;
                            let mask = GlyphMask {
                                location: region.location(),
                                left: rect.x,
                                top: rect.y,
                                format: stored,
                            };
                            (GlyphSlot::Mask { mask, region }, Some(mask))
                        }
                        None => (GlyphSlot::Unusable, None),
                    }
                }
                _ => (GlyphSlot::Unusable, None),
            };
            if matches!(slot, GlyphSlot::Unusable) {
                result = Err(RunFallback::Mask);
            }
            self.glyphs.insert(*key, slot);
            self.made_masks.push(mask);
        }
        self.counters.uploading += start.elapsed();
        result
    }

    fn abandon_requests(&mut self) {
        for key in self.request_keys.drain(..) {
            if let Some(GlyphSlot::Requested(_)) = self.glyphs.get(&key) {
                self.glyphs.remove(&key);
            }
        }
    }

    /// Draws that read the atlases must run before the last strike reference is dropped.
    pub fn keep_only_fonts(&mut self, context_id: u64, page_font_ids: Option<&[u64]>) {
        let mut released = Vec::new();
        self.run_fonts.retain(|key, font| {
            let keeps = key.context_id != context_id
                || page_font_ids
                    .is_some_and(|ids| key.resources != PaintingResources::Page || ids.contains(&key.font_id));
            if !keeps && font.drawing == GlyphRunDrawing::Masks {
                released.push(font.strike);
            }
            keeps
        });
        self.release_strikes(&released);
    }

    /// Draws that read the atlases must run first.
    pub fn end_frame(&mut self) {
        let mut released = Vec::new();
        let frame = self.frame;
        self.run_fonts.retain(|_, font| {
            let keeps = !font.expires_at_frame_end(frame);
            if !keeps && font.drawing == GlyphRunDrawing::Masks {
                released.push(font.strike);
            }
            keeps
        });
        let forgotten_before = self.counters.forgotten_strikes;
        self.release_strikes(&released);
        self.counters.transformed_strikes_dropped += self.counters.forgotten_strikes - forgotten_before;
        if self.run_fonts.len() > MOST_RUN_FONTS {
            let excess = self.run_fonts.len() - MOST_RUN_FONTS * 3 / 4;
            let unused = self.unused_run_fonts();
            self.evict_run_fonts(unused.into_iter().take(excess).map(|(key, _)| key));
        }
        self.frame = self.frame.saturating_add(1);
        self.transformed_masks_in_frame = 0;
    }

    /// Whether `end_frame()` can drop masks, so that the draws that read the atlas must run first.
    pub fn drops_masks_at_frame_end(&self) -> bool {
        let over_limit = self.run_fonts.len() > MOST_RUN_FONTS;
        self.run_fonts
            .values()
            .any(|font| font.expires_at_frame_end(self.frame) || (over_limit && font.last_frame < self.frame))
    }

    fn unused_run_fonts(&self) -> Vec<(RunFontKey, RunFont)> {
        let mut unused: Vec<_> = self
            .run_fonts
            .iter()
            .filter(|(_, font)| font.last_frame < self.frame)
            .map(|(key, font)| (*key, *font))
            .collect();
        unused.sort_unstable_by_key(|(_, font)| font.last_frame);
        unused
    }

    fn evict_run_fonts(&mut self, keys: impl Iterator<Item = RunFontKey>) {
        let mut released = Vec::new();
        for key in keys {
            if let Some(font) = self.run_fonts.remove(&key) {
                self.counters.unused_run_fonts_evicted = self.counters.unused_run_fonts_evicted.saturating_add(1);
                if font.drawing == GlyphRunDrawing::Masks {
                    released.push(font.strike);
                }
            }
        }
        self.release_strikes(&released);
    }

    /// Takes one user from each of the strikes, and drops the strikes that no run font uses any more, with their masks.
    fn release_strikes(&mut self, released: &[u32]) {
        if released.is_empty() {
            return;
        }
        let mut releases = FastMap::<u32, u32>::default();
        for &index in released {
            let count = releases.entry(index).or_default();
            *count = count.saturating_add(1);
        }
        let mut forgotten = HashSet::<_, BuildHasherDefault<FastHasher>>::default();
        self.strikes.retain(|_, strike| {
            let releases = releases.get(&strike.index).copied().unwrap_or_default();
            strike.users = strike.users.saturating_sub(releases);
            if strike.users == 0 {
                forgotten.insert(strike.index);
            }
            strike.users > 0
        });
        if forgotten.is_empty() {
            return;
        }
        self.counters.forgotten_strikes += forgotten.len() as u64;
        let mut freed = 0;
        self.glyphs.retain(|key, slot| {
            if !forgotten.contains(&strike_index(*key)) {
                return true;
            }
            if let GlyphSlot::Mask { mask, region } = std::mem::replace(slot, GlyphSlot::Empty) {
                match mask.format {
                    GlyphMaskFormat::Coverage => self.atlas.free(region),
                    GlyphMaskFormat::Lcd => self.lcd_atlas.free(region),
                    GlyphMaskFormat::Color => self.color_atlas.free(region),
                }
                freed += 1;
            }
            false
        });
        self.free_strike_indices.extend(forgotten);
        self.counters.forgotten_masks += freed;
    }
}

fn strike_index(key: u64) -> u32 {
    (key >> STRIKE_SHIFT) as u32 & (STRIKE_COUNT - 1)
}

fn make_masks(
    host: &FfiRasterHost,
    request: &FfiGlyphRun,
    color: Color,
    requests: &[FfiGlyphMaskRequest],
    made: &mut MadeMasks,
) {
    made.masks.clear();
    made.masks.resize(requests.len(), None);
    made.bytes.clear();
    unsafe extern "C" fn receive(receiver: *mut c_void, index: usize, rect: IntRect, bytes: ak::Span<'_, u8>) {
        // SAFETY: The receiver is the masks below, and the host lends the bytes for the call.
        let (made, bytes) = unsafe { (&mut *receiver.cast::<MadeMasks>(), bytes.as_slice()) };
        let size = rect.width.max(0) as usize * rect.height.max(0) as usize;
        let fits = [1, 3, 4]
            .iter()
            .any(|bytes_per_pixel| bytes.len() == bytes_per_pixel * size);
        if rect.width < 0 || !fits || index >= made.masks.len() {
            return;
        }
        let start = made.bytes.len();
        made.bytes.extend_from_slice(bytes);
        made.masks[index] = Some((rect, start..made.bytes.len()));
    }
    // SAFETY: The host outlives the cache, reads the run and the requests during the call, and calls the receiver only
    //         before it returns.
    unsafe {
        (host.make_glyph_masks)(
            host.host,
            request,
            color,
            ak::Span::new(requests),
            (&raw mut *made).cast(),
            receive,
        );
    }
}

/// The top three bits of each channel are repeated to make eight bits. The key is the top three bits of the Rec. 709 luminance.
fn luminance_class(color: Color) -> u32 {
    let widened = |channel: u8| {
        let top = u32::from(channel >> 5);
        top << 5 | top << 2 | top >> 1
    };
    let luminance = (54 * widened(color.red()) + 183 * widened(color.green()) + 19 * widened(color.blue())) >> 8;
    luminance >> 5
}

/// LCD keys use the top three bits of each channel and the alpha. Other formats use the host's color class.
fn color_key(color: Color, font: &RunFont) -> u32 {
    if font.mask_format == GlyphMaskFormat::Lcd {
        let classes =
            u32::from(color.red() >> 5) << 6 | u32::from(color.green() >> 5) << 3 | u32::from(color.blue() >> 5);
        return u32::from(color.alpha()) << 9 | classes;
    }
    match font.mask_color_key {
        GlyphMaskColorKey::Rgb => color.0 & 0x00ff_ffff,
        GlyphMaskColorKey::Luminance => luminance_class(color),
        GlyphMaskColorKey::TopTwoBitsOfChannels => {
            u32::from(color.red() >> 6) << 4 | u32::from(color.green() >> 6) << 2 | u32::from(color.blue() >> 6)
        }
    }
}

/// The host draws the masks in a color with the same key. It is opaque, except for LCD masks.
fn mask_color(color: Color, font: &RunFont) -> Color {
    if font.mask_format == GlyphMaskFormat::Lcd {
        Color::from_rgba(
            color.red() & 0xe0,
            color.green() & 0xe0,
            color.blue() & 0xe0,
            color.alpha(),
        )
    } else {
        match font.mask_color_key {
            GlyphMaskColorKey::Rgb => color.with_alpha(255),
            GlyphMaskColorKey::Luminance => {
                let gray = (luminance_class(color) * 32) as u8;
                Color::from_rgb(gray, gray, gray)
            }
            GlyphMaskColorKey::TopTwoBitsOfChannels => {
                Color::from_rgb(color.red() & 0xc0, color.green() & 0xc0, color.blue() & 0xc0)
            }
        }
    }
}

fn atlas_texel_bytes(format: AtlasFormat) -> u64 {
    match format {
        AtlasFormat::Mask => 1,
        AtlasFormat::LcdMask | AtlasFormat::Color => 4,
    }
}

fn atlas_bytes(atlas: &Atlas) -> (u64, u64) {
    let bytes_per_texel = atlas_texel_bytes(atlas.format());
    (0..atlas.page_count())
        .filter_map(|page| atlas.page_usage(page))
        .fold((0, 0), |(bytes, used), usage| {
            (
                bytes + u64::from(usage.width) * u64::from(usage.height) * bytes_per_texel,
                used + usage.used_texels * bytes_per_texel,
            )
        })
}
