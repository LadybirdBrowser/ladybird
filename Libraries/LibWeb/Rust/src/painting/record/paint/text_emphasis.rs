/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where the emphasis marks of a text fragment go, for painting them and for the ink they add to the fragment.
//! https://drafts.csswg.org/css-text-decor-4/#emphasis-marks

use crate::css::css_enums::{text_orientation, writing_mode};
use crate::css::css_pixels::{CssPixelRect, CssPixels};
use crate::layout::inline_content::baseline_in_upright_em;
use crate::layout::node_data::NodeSlotId;
use crate::layout::text_chunker::GraphemeSegmenter;
use crate::layout::text_emphasis::{EmphasisMark, character_takes_emphasis_mark, text_is_marked};
use crate::painting::display_list::commands::{DisplayListGlyph, FontResourceId};
use crate::painting::display_list::device_pixels::DevicePixelConverter;
use crate::painting::display_list::recorder::GlyphRunForRecording;
use crate::painting::paint_read::PaintRead;
use crate::painting::paintable_data::FragmentRecord;
use crate::painting::record::paint::text::{GlyphRunEmission, emission_of_glyphs};
use crate::painting::record::paint::text_decoration::composition_decoration_box;
use crate::painting::space::Space;
use crate::painting::text_fragment;
use libgfx_rust::font::FontHandle;
use libgfx_rust::text_layout::{GlyphBuffer, PlacedGlyph, ShapingLanguage, TextType};
use libgfx_rust::{Color, FloatRect, IntRect};

/// The emphasis marks of a range of a fragment's text, as a run of glyphs of their own.
pub(crate) struct EmphasisMarkRun {
    pub(crate) font: FontHandle,
    pub(crate) glyphs: GlyphBuffer,
    pub(crate) color: Color,
    /// The box that the marks are placed against, and that their run is turned with: that of the marked text.
    rect: CssPixelRect,
    baseline: CssPixels,
    writing_mode: u8,
    bounding_box: FloatRect,
    font_smoothing: u8,
}

impl EmphasisMarkRun {
    /// The marks of the code units `offsets` of a fragment of `block` that is painted in `space`. A `highlight_color` takes the place of the
    /// element's own color, where the marks have that.
    pub(crate) fn of(
        source: &impl PaintRead,
        block: NodeSlotId,
        fragment_index: u32,
        space: Space,
        offsets: std::ops::Range<usize>,
        highlight_color: Option<Color>,
    ) -> Option<Self> {
        let side = source.committed_side_data(block);
        let fragment = &side.fragments()[fragment_index as usize];
        let run = fragment.glyph_run.as_ref()?;
        let style = crate::painting::first_line::LineStyles::of_fragment(source, block, fragment)
            .style(fragment.style_source)?;
        // OPTIMIZATION: Hardly any text is marked, and the rest needs no lookups to tell.
        if !text_is_marked(style) {
            return None;
        }
        // NB: An ellipsis stands in for text that isn't shown, and is punctuation, which takes no marks.
        if fragment.is_block_ellipsis || fragment.is_text_overflow_ellipsis {
            return None;
        }
        // https://drafts.csswg.org/css-writing-modes-4/#text-combine-layout
        // "For other text layout purposes, e.g. emphasis marks, text-decoration, spacing, etc. the resulting
        //  composition is treated as a single glyph representing the Object Replacement Character U+FFFC."
        let composition_box = composition_decoration_box(source, block, fragment).map(|rect| rect.in_space(space));
        let writing_mode = if composition_box.is_some() {
            source
                .node_style_if_live(source.node_parent_if_live(block)?)?
                .writing_mode()
        } else {
            style.writing_mode()
        };
        let mark = EmphasisMark::in_writing_mode(style, writing_mode)?;

        // The centers of the marked characters, from the line-left edge of the text.
        let (rect, centers) = match composition_box {
            Some(_) if fragment_index != 0 || offsets.start != 0 => return None,
            Some(composition_box) => (composition_box, vec![composition_box.height.to_float() / 2.0]),
            None => (
                text_fragment::page_rect(source, fragment).in_space(space),
                centers_of_marked_characters(source, fragment, run, offsets)?,
            ),
        };
        if centers.is_empty() {
            return None;
        }

        let is_upright_run = composition_box.is_some() || run.is_upright;
        // NB: The marks of vertical text are upright, whichever way the characters they mark are set, except where
        //     text-orientation or the writing mode sets all text sideways.
        let marks_are_upright = is_upright_run
            || (matches!(
                fragment.writing_mode,
                writing_mode::VERTICAL_RL | writing_mode::VERTICAL_LR
            ) && style.text_orientation() != text_orientation::SIDEWAYS);
        let shape = libgfx_rust::text_layout::shape_text_shared(
            &mark.font,
            &mark.text,
            TextType::Common,
            0.0,
            0.0,
            Default::default(),
            marks_are_upright,
            ShapingLanguage::default(),
        );
        let (ascent, descent) = (mark.ascent().to_float(), mark.descent().to_float());
        // https://drafts.csswg.org/css-text-decor-4/#text-emphasis-position-property
        // "If emphasis marks are applied to characters for which ruby is drawn in the same position as the emphasis
        //  mark, the emphasis marks are placed outside the ruby."
        let ruby_reach = reach_of_ruby_annotations(source, block, fragment, space, rect, writing_mode, mark.is_over);
        // Where the origin of the mark at a center goes, in a run that starts at the baseline of the run below.
        let mut origin_of: Box<dyn FnMut(f32) -> (f32, f32)> = if marks_are_upright {
            let width: f32 = shape.glyphs().placed().map(|placed| placed.glyph.advance).sum();
            // NB: The line-over side is on the right here, as these writing modes turn sideways text clockwise.
            let strip_center = if mark.is_over {
                rect.width.to_float() + ruby_reach + (ascent + descent) / 2.0
            } else {
                -ruby_reach - (ascent + descent) / 2.0
            };
            let em = mark.font.facts().pixel_size;
            let baseline = baseline_in_upright_em(&mark.font);
            Box::new(move |center| (strip_center - width / 2.0, center - em / 2.0 + baseline))
        } else {
            let baseline = fragment.baseline.to_float();
            let line_extent = if text_fragment::is_horizontal(fragment) {
                rect.height
            } else {
                rect.width
            };
            let y = if mark.is_over {
                -baseline - ruby_reach - descent
            } else {
                line_extent.to_float() - baseline + ruby_reach + ascent
            };
            let width = shape.width();
            Box::new(move |center| (center - width / 2.0, y))
        };
        let mut glyphs = GlyphBuffer::default();
        for center in centers {
            let (x, y) = origin_of(center);
            // NB: The glyphs of an upright mark are shaped along the line, but drawn across it.
            for placed in shape.glyphs().placed() {
                glyphs.push_placed(PlacedGlyph {
                    x: x + placed.x,
                    y: y + placed.y,
                    cluster_start: 0,
                    ..placed
                });
            }
        }
        let bounding_box = FloatRect::from_array(libgfx_rust::text_layout::glyph_run_bounding_box(
            &mark.font, &glyphs, 1.0,
        ));
        let color = style.inherited_text().text_emphasis_color;
        Some(Self {
            font: mark.font,
            glyphs,
            color: match highlight_color {
                Some(highlight_color) if color.is_current_color => highlight_color,
                _ => Color(color.resolve(style.current_color())),
            },
            rect,
            baseline: if marks_are_upright {
                CssPixels::default()
            } else {
                fragment.baseline
            },
            writing_mode: if marks_are_upright {
                writing_mode::HORIZONTAL_TB
            } else {
                fragment.writing_mode
            },
            bounding_box,
            font_smoothing: style.inherited_text().font_smoothing,
        })
    }

    /// The part of their space that the marks are drawn in.
    pub(crate) fn ink_rect(&self) -> CssPixelRect {
        text_fragment::rect_of_glyphs_at(self.bounding_box, self.baseline, self.writing_mode, self.rect)
    }

    pub(crate) fn emission(&self, converter: DevicePixelConverter, scale: f64) -> (GlyphRunEmission, IntRect) {
        let device_rect = converter.enclosing_device_rect(self.rect);
        let emission = emission_of_glyphs(
            self.bounding_box,
            self.baseline,
            self.writing_mode,
            self.rect,
            device_rect,
            scale,
        );
        (emission, device_rect)
    }

    pub(crate) fn for_recording(
        &self,
        font_id: u64,
    ) -> GlyphRunForRecording<impl IntoIterator<Item = DisplayListGlyph> + '_> {
        GlyphRunForRecording {
            font_smoothing: self.font_smoothing,
            font_id: FontResourceId(font_id),
            horizontal_scale: 1.0,
            glyphs: self
                .glyphs
                .placed()
                .filter(|placed| placed.glyph.should_paint())
                .map(DisplayListGlyph::from),
        }
    }
}

fn centers_of_marked_characters(
    source: &impl PaintRead,
    fragment: &FragmentRecord,
    run: &crate::painting::paintable_data::GlyphRunRecord,
    offsets: std::ops::Range<usize>,
) -> Option<Vec<f32>> {
    let text = &source.rendered_text(fragment.layout_node)?.text;
    let length = fragment.length_in_code_units();
    // NB: Only the text of the range is segmented, as a text node may be laid out in many fragments and painted in many
    //     ranges, along with a few code units before it: a character that the range starts in the middle of was marked
    //     where it starts.
    const CODE_UNITS_BEFORE: usize = 32;
    let range_start = fragment.start() + offsets.start.min(length);
    let before = range_start.min(CODE_UNITS_BEFORE);
    let segmented_start = range_start - before;
    let segmented_end = (fragment.start() + offsets.end.min(length)).min(text.len());
    let segmented_text = text.get(segmented_start..segmented_end)?;
    let (start, end) = (before, segmented_text.len());
    let segmenter = GraphemeSegmenter::new(segmented_text);
    Some(run.with_cluster_geometry(|geometry| {
        let mut centers = Vec::new();
        // NB: Each upright glyph takes one em of the vertical line, however wide it is.
        let em = run.font.facts().pixel_size;
        // NB: The position of a glyph is that of the top of its font's ascent.
        let ascent = run.font.facts().metrics.ascent;
        let first_baseline = fragment.baseline.to_float();
        let mut upright_glyphs: Vec<(usize, f32)> = Vec::new();
        if run.is_upright {
            upright_glyphs.extend(
                run.glyphs
                    .placed()
                    .map(|placed| (placed.cluster_start as usize, placed.y)),
            );
            upright_glyphs.sort_by_key(|&(cluster_start, _)| cluster_start);
        }
        let upright_center = |start: usize, end: usize| {
            let first = upright_glyphs.partition_point(|&(cluster_start, _)| cluster_start < start);
            let &(_, y) = upright_glyphs
                .get(first)
                .filter(|&&(cluster_start, _)| cluster_start < end)?;
            Some(first_baseline + y + ascent - baseline_in_upright_em(&run.font) + em / 2.0)
        };
        let mut character = segmenter.next_boundary(start, true);
        while let Some(character_start) = character.filter(|&offset| offset < end) {
            let next = segmenter.next_boundary(character_start, false);
            let character_end = next.unwrap_or(end).min(end);
            character = next;
            if !character_takes_emphasis_mark(text, segmented_start + character_start) {
                continue;
            }
            let (start, end) = (
                segmented_start + character_start - fragment.start(),
                segmented_start + character_end - fragment.start(),
            );
            if run.is_upright {
                centers.extend(upright_center(start, end));
                continue;
            }
            if let Some((left, right)) = geometry.drawn_extent(start, end, length) {
                centers.push((left + right) / 2.0);
            }
        }
        centers
    }))
}

/// How far the annotations of the ruby around a fragment's text reach past the text's box `rect` in `space`, on its
/// line-over or line-under side.
fn reach_of_ruby_annotations(
    source: &impl PaintRead,
    block: NodeSlotId,
    fragment: &FragmentRecord,
    space: Space,
    rect: CssPixelRect,
    writing_mode: u8,
    over: bool,
) -> f32 {
    // The outermost ruby around a text, and whether the text is in an annotation.
    let ruby_around = |style_source: NodeSlotId| {
        let mut outermost_ruby = None;
        let mut in_annotation = false;
        let mut node = Some(style_source);
        while let Some(current) = node.filter(|&node| node != block) {
            if let Some(style) = source.node_style_if_live(current) {
                let display = style.display();
                if display.is_ruby_inside() {
                    outermost_ruby = Some(current);
                }
                in_annotation |= display.is_ruby_annotation();
            }
            node = source.node_parent_if_live(current);
        }
        (outermost_ruby, in_annotation)
    };
    let (Some(ruby), false) = ruby_around(fragment.style_source) else {
        return 0.0;
    };
    let side = source.committed_side_data(block);
    let pieces = side.inline_box_pieces();
    let piece_indices = side.inline_box_piece_indices(ruby);
    // NB: The pieces of an inline box are in line order.
    let first = piece_indices.partition_point(|&index| pieces[index as usize].line_index < fragment.line_index);
    piece_indices[first..]
        .iter()
        .map(|&index| &pieces[index as usize])
        .take_while(|piece| piece.line_index == fragment.line_index)
        .flat_map(|piece| piece.fragment_indices())
        .map(|index| &side.fragments()[index as usize])
        .filter(|other| ruby_around(other.style_source).1)
        .map(|annotation| {
            let annotation = text_fragment::page_rect(source, annotation).in_space(space);
            match (writing_mode, over) {
                (writing_mode::HORIZONTAL_TB, true) => rect.y - annotation.y,
                (writing_mode::HORIZONTAL_TB, false) => annotation.bottom() - rect.bottom(),
                (writing_mode::SIDEWAYS_LR, true) => rect.x - annotation.x,
                (writing_mode::SIDEWAYS_LR, false) | (_, true) => annotation.right() - rect.right(),
                (_, false) => rect.x - annotation.x,
            }
        })
        .fold(CssPixels::default(), CssPixels::max)
        .to_float()
}
