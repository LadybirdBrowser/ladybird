/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use crate::layout::node_data::NodeKind;
use crate::layout::node_data::NodeSlotId;
use crate::layout::node_facts;
use crate::painting::fragment_ownership;
use crate::painting::paintable_data::FragmentRecord;
use crate::painting::paintable_rows::PaintableRowsRead;
use crate::painting::text_fragment;
use ak::float_format::format_f32;
use libgfx_rust::{FloatPoint, FloatRect, FloatSize, IntPoint, IntRect, IntSize};
use std::fmt::Write;

pub(crate) fn push_class_name(out: &mut Vec<u8>, kind: NodeKind) {
    debug_assert!(kind != NodeKind::Unset, "Unset layout node kind has no class name");
    out.extend_from_slice(format!("{kind:?}").as_bytes());
}

fn push_usize(out: &mut Vec<u8>, value: usize) {
    out.extend_from_slice(value.to_string().as_bytes());
}

pub(crate) struct Utf8Sink<'a>(pub(crate) &'a mut Vec<u8>);

impl Write for Utf8Sink<'_> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0.extend_from_slice(text.as_bytes());
        Ok(())
    }
}

pub(crate) fn push_css_pixels(output: &mut impl Write, value: CssPixels) {
    let raw = value.raw_value();
    if raw < 0 {
        let _ = output.write_char('-');
    }
    let magnitude = raw.unsigned_abs();
    let _ = write!(output, "{}", magnitude / 64);
    let frac = magnitude % 64;
    if frac != 0 {
        let mut digits = format!("{:06}", u64::from(frac) * 15625);
        while digits.ends_with('0') {
            digits.pop();
        }
        let _ = write!(output, ".{digits}");
    }
}

pub(crate) fn push_css_pixel_point(output: &mut impl Write, point: CssPixelPoint) {
    let _ = output.write_char('[');
    push_css_pixels(output, point.x);
    let _ = output.write_char(',');
    push_css_pixels(output, point.y);
    let _ = output.write_char(']');
}

pub(crate) fn push_css_pixel_rect(output: &mut impl Write, rect: CssPixelRect) {
    let _ = output.write_char('[');
    push_css_pixels(output, rect.x);
    let _ = output.write_char(',');
    push_css_pixels(output, rect.y);
    let _ = output.write_char(' ');
    push_css_pixels(output, rect.width);
    let _ = output.write_char('x');
    push_css_pixels(output, rect.height);
    let _ = output.write_char(']');
}

pub(crate) fn push_code_point(out: &mut Vec<u8>, code_point: u32) {
    if code_point < 0x80 {
        out.push(code_point as u8);
    } else if code_point < 0x800 {
        out.push(0xC0 | (code_point >> 6) as u8);
        out.push(0x80 | (code_point & 0x3F) as u8);
    } else if code_point < 0x10000 {
        out.push(0xE0 | (code_point >> 12) as u8);
        out.push(0x80 | ((code_point >> 6) & 0x3F) as u8);
        out.push(0x80 | (code_point & 0x3F) as u8);
    } else {
        out.push(0xF0 | (code_point >> 18) as u8);
        out.push(0x80 | ((code_point >> 12) & 0x3F) as u8);
        out.push(0x80 | ((code_point >> 6) & 0x3F) as u8);
        out.push(0x80 | (code_point & 0x3F) as u8);
    }
}

pub(crate) fn push_text_wtf8(out: &mut Vec<u8>, code_units: &[u16]) {
    crate::css::serialize::for_each_code_point_utf16(code_units, |code_point| push_code_point(out, code_point));
}

pub(crate) fn push_indent(out: &mut Vec<u8>, indent: usize) {
    for _ in 0..indent {
        out.extend_from_slice(b"  ");
    }
}

fn dump_fragment(
    out: &mut Vec<u8>,
    layout_arena: &impl PaintableRowsRead,
    fragment: &FragmentRecord,
    fragment_index: usize,
    indent: usize,
    interactive: bool,
) {
    let (color_on, color_off): (&[u8], &[u8]) = if interactive {
        (b"\x1b[35;1m", b"\x1b[0m")
    } else {
        (b"", b"")
    };
    push_indent(out, indent);
    out.extend_from_slice(b"  ");
    out.extend_from_slice(color_on);
    out.extend_from_slice(b"frag ");
    push_usize(out, fragment_index);
    out.extend_from_slice(color_off);
    let Some(kind) = layout_arena.node_kind_if_live(fragment.layout_node) else {
        out.extend_from_slice(b" with detached layout node\n");
        return;
    };
    out.extend_from_slice(b" from ");
    push_class_name(out, kind);
    out.extend_from_slice(b" start: ");
    push_usize(out, fragment.start());
    out.extend_from_slice(b", length: ");
    push_usize(out, fragment.length_in_code_units());
    out.extend_from_slice(b", rect: ");
    push_css_pixel_rect(
        &mut Utf8Sink(out),
        text_fragment::page_rect(layout_arena, fragment).on_page(),
    );
    out.extend_from_slice(b" baseline: ");
    push_css_pixels(&mut Utf8Sink(out), fragment.baseline);
    out.push(b'\n');
    if fragment.length_in_code_units() > 0 {
        push_indent(out, indent);
        out.extend_from_slice(b"      \"");
        if node_facts::kind_is_text(kind)
            && let Some(content) = layout_arena.rendered_text(fragment.layout_node)
        {
            let end = fragment
                .start()
                .saturating_add(fragment.length_in_code_units())
                .min(content.text.len());
            let start = fragment.start().min(end);
            push_text_wtf8(out, &content.text[start..end]);
        }
        out.extend_from_slice(b"\"\n");
    }
}

pub(crate) fn dump_block_fragments(
    out: &mut Vec<u8>,
    layout_arena: &impl PaintableRowsRead,
    block: NodeSlotId,
    indent: usize,
    interactive: bool,
) {
    let mut fragment_index = 0usize;
    for fragment in layout_arena.committed_side_data(block).fragments() {
        if layout_arena.node_kind_if_live(fragment.layout_node).is_some()
            && fragment_ownership::nearest_fragmented_inline_ancestor(layout_arena, fragment.layout_node).is_some()
        {
            continue;
        }
        dump_fragment(out, layout_arena, fragment, fragment_index, indent, interactive);
        fragment_index += 1;
    }
}

pub(crate) fn dump_inline_piece_fragments(
    out: &mut Vec<u8>,
    layout_arena: &impl PaintableRowsRead,
    inline_paintable: NodeSlotId,
    indent: usize,
    interactive: bool,
) {
    let Some(root) = layout_arena.inline_pieces_root(inline_paintable) else {
        return;
    };
    let root_side = layout_arena.committed_side_data(root);
    for piece_index in root_side.inline_box_piece_indices(inline_paintable) {
        let piece = &root_side.inline_box_pieces()[*piece_index as usize];
        let mut fragment_index_within_piece = 0usize;
        for fragment_index in piece.fragment_indices() {
            let fragment = &root_side.fragments()[fragment_index as usize];
            if layout_arena.node_kind_if_live(fragment.layout_node).is_some()
                && fragment_ownership::nearest_fragmented_inline_ancestor(layout_arena, fragment.layout_node)
                    != Some(piece.node)
            {
                continue;
            }
            dump_fragment(
                out,
                layout_arena,
                fragment,
                fragment_index_within_piece,
                indent,
                interactive,
            );
            fragment_index_within_piece += 1;
        }
    }
}

pub(crate) fn push_float_like_ak(output: &mut String, value: f32) {
    output.push_str(&format_f32(value));
}

pub(crate) fn push_int_point(output: &mut String, point: IntPoint) {
    let _ = write!(output, "[{},{}]", point.x, point.y);
}

pub(crate) fn push_float_point(output: &mut String, point: FloatPoint) {
    output.push('[');
    push_float_like_ak(output, point.x);
    output.push(',');
    push_float_like_ak(output, point.y);
    output.push(']');
}

pub(crate) fn push_int_size(output: &mut String, size: IntSize) {
    let _ = write!(output, "[{}x{}]", size.width, size.height);
}

pub(crate) fn push_float_size(output: &mut String, size: FloatSize) {
    output.push('[');
    push_float_like_ak(output, size.width);
    output.push('x');
    push_float_like_ak(output, size.height);
    output.push(']');
}

pub(crate) fn push_int_rect_components(output: &mut String, rect: IntRect) {
    let _ = write!(output, "{},{} {}x{}", rect.x, rect.y, rect.width, rect.height);
}

pub(crate) fn push_int_rect(output: &mut String, rect: IntRect) {
    output.push('[');
    push_int_rect_components(output, rect);
    output.push(']');
}

pub(crate) fn push_affine_transform(output: &mut String, transform: libgfx_rust::AffineTransform) {
    output.push('[');
    for (index, value) in transform.values.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        push_float_like_ak(output, *value);
    }
    output.push(']');
}

pub(crate) fn push_float_rect(output: &mut String, rect: FloatRect) {
    output.push('[');
    push_float_like_ak(output, rect.x);
    output.push(',');
    push_float_like_ak(output, rect.y);
    output.push(' ');
    push_float_like_ak(output, rect.width);
    output.push('x');
    push_float_like_ak(output, rect.height);
    output.push(']');
}
