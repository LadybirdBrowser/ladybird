/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The outlines of the glyphs of a font, as HarfBuzz draws them, or CoreText for the fonts that only it can draw.

use super::geometry::PathGeometry;
use crate::font::FontHandle;
use crate::geometry::FloatPoint;
use crate::glyph_ink::harfbuzz_scale;
use crate::harfbuzz::{self, HbDrawFuncs, HbDrawState, ImmutableDrawFuncs};
use std::ffi::c_void;
use std::sync::OnceLock;

/// Maps the coordinates of a glyph outline from font units, with y up, to pixels, with y down. A contour starts only at
/// its first segment that goes somewhere, and segments that stay at one point are left out, so contours of a single
/// point, which fonts use as anchors, add nothing to the path.
struct GlyphOutline<'a> {
    outline: &'a mut PathGeometry,
    units_to_pixels_x: f32,
    units_to_pixels_y: f32,
    has_contour: bool,
    current_x: f32,
    current_y: f32,
}

impl GlyphOutline<'_> {
    fn to_pixels(&self, x: f32, y: f32) -> FloatPoint {
        FloatPoint {
            x: x * self.units_to_pixels_x,
            // Subtract from 0, so that a point on the baseline gets 0 and not -0.
            y: 0.0 - y * self.units_to_pixels_y,
        }
    }

    fn is_at(&self, to_x: f32, to_y: f32) -> bool {
        self.current_x == to_x && self.current_y == to_y
    }

    fn go_to(&mut self, to_x: f32, to_y: f32) {
        if !self.has_contour {
            self.has_contour = true;
            let start = self.to_pixels(self.current_x, self.current_y);
            self.outline.contour_move_to(start);
        }
        self.current_x = to_x;
        self.current_y = to_y;
    }

    fn close_contour(&mut self) {
        if !self.has_contour {
            return;
        }
        self.outline.contour_close();
        self.has_contour = false;
    }
}

unsafe extern "C" fn move_to(
    _: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    _: *mut HbDrawState,
    to_x: f32,
    to_y: f32,
    _: *mut c_void,
) {
    // SAFETY: HarfBuzz hands back the outline that it was given to draw into, which nothing else uses meanwhile.
    let outline = unsafe { &mut *draw_data.cast::<GlyphOutline>() };
    outline.close_contour();
    outline.current_x = to_x;
    outline.current_y = to_y;
}

unsafe extern "C" fn line_to(
    _: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    _: *mut HbDrawState,
    to_x: f32,
    to_y: f32,
    _: *mut c_void,
) {
    // SAFETY: As for move_to().
    let outline = unsafe { &mut *draw_data.cast::<GlyphOutline>() };
    if outline.is_at(to_x, to_y) {
        return;
    }
    outline.go_to(to_x, to_y);
    let to = outline.to_pixels(to_x, to_y);
    outline.outline.contour_line_to(to);
}

unsafe extern "C" fn quadratic_to(
    _: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    _: *mut HbDrawState,
    control_x: f32,
    control_y: f32,
    to_x: f32,
    to_y: f32,
    _: *mut c_void,
) {
    // SAFETY: As for move_to().
    let outline = unsafe { &mut *draw_data.cast::<GlyphOutline>() };
    if outline.is_at(control_x, control_y) && outline.is_at(to_x, to_y) {
        return;
    }
    outline.go_to(to_x, to_y);
    let control = outline.to_pixels(control_x, control_y);
    let to = outline.to_pixels(to_x, to_y);
    outline.outline.contour_quad_to(control, to);
}

#[allow(
    clippy::too_many_arguments,
    reason = "HarfBuzz gives the points one coordinate at a time"
)]
unsafe extern "C" fn cubic_to(
    _: *mut HbDrawFuncs,
    draw_data: *mut c_void,
    _: *mut HbDrawState,
    control1_x: f32,
    control1_y: f32,
    control2_x: f32,
    control2_y: f32,
    to_x: f32,
    to_y: f32,
    _: *mut c_void,
) {
    // SAFETY: As for move_to().
    let outline = unsafe { &mut *draw_data.cast::<GlyphOutline>() };
    if outline.is_at(control1_x, control1_y) && outline.is_at(control2_x, control2_y) && outline.is_at(to_x, to_y) {
        return;
    }
    outline.go_to(to_x, to_y);
    let control1 = outline.to_pixels(control1_x, control1_y);
    let control2 = outline.to_pixels(control2_x, control2_y);
    let to = outline.to_pixels(to_x, to_y);
    outline.outline.contour_cubic_to(control1, control2, to);
}

unsafe extern "C" fn close_path(_: *mut HbDrawFuncs, draw_data: *mut c_void, _: *mut HbDrawState, _: *mut c_void) {
    // SAFETY: As for move_to().
    unsafe { &mut *draw_data.cast::<GlyphOutline>() }.close_contour();
}

// NB: HarfBuzz emits the implicit line that closes each contour as a regular line_to before close_path. The
//     quadratic callback must be set, otherwise HarfBuzz converts quadratic segments to cubics.
fn glyph_outline_draw_funcs() -> *mut HbDrawFuncs {
    // NB: Made once and never let go of, as each copy of the crate makes its own, which only costs one more.
    static GLYPH_OUTLINE_DRAW_FUNCS: OnceLock<ImmutableDrawFuncs> = OnceLock::new();
    GLYPH_OUTLINE_DRAW_FUNCS
        .get_or_init(|| {
            // SAFETY: The draw functions are this thread's own until they are made immutable and published.
            unsafe {
                let funcs = harfbuzz::hb_draw_funcs_create();
                harfbuzz::hb_draw_funcs_set_move_to_func(funcs, move_to, std::ptr::null_mut(), None);
                harfbuzz::hb_draw_funcs_set_line_to_func(funcs, line_to, std::ptr::null_mut(), None);
                harfbuzz::hb_draw_funcs_set_quadratic_to_func(funcs, quadratic_to, std::ptr::null_mut(), None);
                harfbuzz::hb_draw_funcs_set_cubic_to_func(funcs, cubic_to, std::ptr::null_mut(), None);
                harfbuzz::hb_draw_funcs_set_close_path_func(funcs, close_path, std::ptr::null_mut(), None);
                ImmutableDrawFuncs::new(funcs)
            }
        })
        .as_ptr()
}

fn draw_outline(font: &FontHandle, glyph_id: u16, outline: &mut PathGeometry) {
    let Some((x_scale, y_scale)) = harfbuzz_scale(font) else {
        return;
    };
    let pixel_size = font.facts().pixel_size;
    let mut glyph_outline = GlyphOutline {
        outline,
        units_to_pixels_x: pixel_size / x_scale as f32,
        units_to_pixels_y: pixel_size / y_scale as f32,
        has_contour: false,
        current_x: 0.0,
        current_y: 0.0,
    };
    // SAFETY: The handle keeps the font live, and any number of threads may draw with it at once. The draw functions
    //         are immutable, and the callbacks write only to the local outline, which outlives this call.
    unsafe {
        harfbuzz::hb_font_draw_glyph(
            font.harfbuzz_font(),
            u32::from(glyph_id),
            glyph_outline_draw_funcs(),
            (&raw mut glyph_outline).cast(),
        );
    }
    glyph_outline.close_contour();
}

/// Calls `visit` with each glyph and its outline, in pixels with its origin on the baseline.
pub(super) fn draw_glyph_outlines(font: &FontHandle, glyph_ids: &[u16], mut visit: impl FnMut(u16, &PathGeometry)) {
    // HarfBuzz cannot draw the outlines of some fonts that CoreText gives, such as the hvgl outlines of PingFang.
    let typeface = font.typeface();
    if typeface.facts().has_hvgl_table
        && let Some(platform_font) = typeface.platform_font()
    {
        let facts = font.facts();
        let variations = facts.request.variations.as_slice();
        if platform_font.visit_glyph_outlines(facts.pixel_size, variations, glyph_ids, &mut visit) {
            return;
        }
    }

    let mut outline = PathGeometry::new();
    for &glyph_id in glyph_ids {
        outline.clear();
        draw_outline(font, glyph_id, &mut outline);
        visit(glyph_id, &outline);
    }
}

#[cfg(test)]
mod tests {
    use super::super::geometry::PathVerb;
    use super::*;

    fn point(x: f32, y: f32) -> FloatPoint {
        FloatPoint { x, y }
    }

    /// The outline that the calls draw, for a font of 100 units per em at a size of 200 pixels.
    fn drawn(draw: impl FnOnce(*mut c_void)) -> PathGeometry {
        let mut outline = PathGeometry::new();
        let mut glyph_outline = GlyphOutline {
            outline: &mut outline,
            units_to_pixels_x: 2.0,
            units_to_pixels_y: 2.0,
            has_contour: false,
            current_x: 0.0,
            current_y: 0.0,
        };
        draw((&raw mut glyph_outline).cast());
        glyph_outline.close_contour();
        outline
    }

    #[test]
    fn contours_of_a_single_point_add_nothing() {
        let (funcs, state, user_data) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: The callbacks use only the outline, which is live.
        let outline = drawn(|data| unsafe {
            move_to(funcs, data, state, 5.0, 5.0, user_data);
            line_to(funcs, data, state, 5.0, 5.0, user_data);
            close_path(funcs, data, state, user_data);
            move_to(funcs, data, state, 6.0, 6.0, user_data);
            quadratic_to(funcs, data, state, 6.0, 6.0, 6.0, 6.0, user_data);
            cubic_to(funcs, data, state, 6.0, 6.0, 6.0, 6.0, 6.0, 6.0, user_data);
            close_path(funcs, data, state, user_data);

            move_to(funcs, data, state, 1.0, 0.0, user_data);
            line_to(funcs, data, state, 1.0, 0.0, user_data);
            line_to(funcs, data, state, 3.0, 4.0, user_data);
            close_path(funcs, data, state, user_data);
        });
        assert_eq!(outline.verbs(), [PathVerb::Move, PathVerb::Line, PathVerb::Close]);
        assert_eq!(outline.points(), [point(2.0, 0.0), point(6.0, -8.0)]);
        assert!(outline.points()[0].y.is_sign_positive());
    }

    #[cfg(feature = "link-harfbuzz")]
    #[test]
    fn harfbuzz_draws_quadratic_segments_as_they_are() {
        unsafe extern "C" {
            fn hb_draw_move_to(
                draw_funcs: *mut HbDrawFuncs,
                draw_data: *mut c_void,
                state: *mut HbDrawState,
                to_x: f32,
                to_y: f32,
            );
            fn hb_draw_quadratic_to(
                draw_funcs: *mut HbDrawFuncs,
                draw_data: *mut c_void,
                state: *mut HbDrawState,
                control_x: f32,
                control_y: f32,
                to_x: f32,
                to_y: f32,
            );
            fn hb_draw_close_path(draw_funcs: *mut HbDrawFuncs, draw_data: *mut c_void, state: *mut HbDrawState);
        }

        // HB_DRAW_STATE_DEFAULT
        let mut state = HbDrawState {
            path_open: 0,
            path_start_x: 0.0,
            path_start_y: 0.0,
            current_x: 0.0,
            current_y: 0.0,
            reserved: [0; 7],
        };
        let funcs = glyph_outline_draw_funcs();
        // SAFETY: The draw functions, the state and the outline are live, and only this thread uses the last two.
        let outline = drawn(|data| unsafe {
            hb_draw_move_to(funcs, data, &raw mut state, 0.0, 0.0);
            hb_draw_quadratic_to(funcs, data, &raw mut state, 1.0, 2.0, 3.0, 0.0);
            hb_draw_close_path(funcs, data, &raw mut state);
        });
        assert_eq!(
            outline.verbs(),
            [PathVerb::Move, PathVerb::Quad, PathVerb::Line, PathVerb::Close]
        );
        assert_eq!(
            outline.points(),
            [point(0.0, 0.0), point(2.0, -4.0), point(6.0, 0.0), point(0.0, 0.0)]
        );
    }
}
