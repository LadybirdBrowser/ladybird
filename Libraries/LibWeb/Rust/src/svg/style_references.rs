/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The resources the `mask`, `clip-path`, `fill` and `stroke` of an SVG element's style name, which the layout tree
//! build resolves through the id index of the document.

use crate::css::computed_value_types::{ComputedSvgPaint, SVG_PAINT_URL};
use crate::css::computed_value_views::{ComputedValuesView, StyleRecordGroups};
use crate::css::style::host_atoms;
use crate::css::style_value::{RetainedString, StyleValueData};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::layout::layout_changes::set_svg_style_references;
use crate::layout::svg_formatting_context::FfiSvgAttributeFacts;
use crate::painting::style_queries::{SEPARATOR_COMMA, handle_value};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The URL `value` holds, where it is a `url()`.
fn url_of(value: &StyleValueData) -> Option<&RetainedString> {
    match value {
        StyleValueData::Url(payload) => Some(&payload.url),
        _ => None,
    }
}

/// The first item of `value`, where it is a comma-separated list, or else `value`.
fn first_comma_item(value: &StyleValueData) -> &StyleValueData {
    match value {
        StyleValueData::ValueList { values, separator, .. } if *separator == SEPARATOR_COMMA => values
            .as_slice()
            .first()
            .expect("a comma-separated list has an item")
            .data(),
        _ => value,
    }
}

/// The URL the paint `paint` names, where it names one.
pub(crate) fn paint_url(paint: &ComputedSvgPaint) -> Option<&RetainedString> {
    if paint.kind != SVG_PAINT_URL {
        return None;
    }
    let url = handle_value(&paint.url).and_then(url_of);
    assert!(url.is_some(), "a url paint holds a url");
    url
}

/// The URLs `mask`, `clip-path`, `fill` and `stroke` name, read from the record's groups rather than through a
/// materialized view: this runs for every SVG graphics element whose style record is replaced, and pinning a record to
/// look at four properties is most of the cost of looking at them.
fn style_reference_urls(style: Option<ComputedValuesView<'_>>) -> [Option<&RetainedString>; 4] {
    let Some(style) = style else {
        return [None; 4];
    };
    let mask = style.mask();
    let svg = style.inherited_svg();
    [
        handle_value(&mask.mask_image).map(first_comma_item).and_then(url_of),
        handle_value(&mask.clip_path).and_then(url_of),
        paint_url(&svg.fill),
        paint_url(&svg.stroke),
    ]
}

/// The decoded fragment identifier `fragment`, the text after the `#` of a URL.
pub(crate) fn decode_fragment_identifier(fragment: &[u16]) -> Vec<u16> {
    if !fragment.contains(&u16::from(b'%')) {
        return fragment.to_vec();
    }
    // NB: A lone surrogate is encoded as the three bytes its code point would take, which the UTF-8 decoder below
    //     replaces with one U+FFFD each, as SVG::decode_fragment_identifier() does.
    let mut encoded = Vec::with_capacity(fragment.len());
    for code_point in char::decode_utf16(fragment.iter().copied()) {
        match code_point {
            Ok(code_point) => encoded.extend_from_slice(code_point.encode_utf8(&mut [0; 4]).as_bytes()),
            Err(error) => {
                let surrogate = error.unpaired_surrogate();
                encoded.extend([
                    0xe0 | (surrogate >> 12) as u8,
                    0x80 | ((surrogate >> 6) & 0x3f) as u8,
                    0x80 | (surrogate & 0x3f) as u8,
                ]);
            }
        }
    }
    let decoded = liburl_rust::url::percent_decode_bytes(&encoded);
    String::from_utf8_lossy(&decoded).encode_utf16().collect()
}

/// The element a reference that a graphics element's style carries names, as the style mirror's id index can answer for
/// it: the URL's decoded fragment, interned as the atom the element's id is indexed under, or 0 for none.
/// `SVGGraphicsElement::resolve_url_to_element(CSS::URL const&)` takes the text after the first `#` of the URL as
/// written, with no base-URL resolution, so `url(other.svg#shape)` names `#shape` in this document. Reproduced here as
/// written.
// FIXME: Complete and use the entire URL, not just the fragment.
fn reference_fragment_atom(host: &DocumentHost, url: Option<&RetainedString>) -> u32 {
    let Some(url) = url else {
        return 0;
    };
    let mut units = Vec::new();
    url.units().append_to(&mut units);
    let Some(fragment_offset) = units.iter().position(|&unit| unit == u16::from(b'#')) else {
        return 0;
    };
    let fragment = decode_fragment_identifier(&units[fragment_offset + 1..]);
    if fragment.is_empty() {
        return 0;
    }
    let fragment = ak::Utf16FlyString::from_utf16(&fragment);
    // SAFETY: The name is a live Utf16FlyString.
    unsafe { host_atoms::intern(host, fragment.raw_identity()) }.0
}

/// The atoms of the resources the `mask`, `clip-path`, `fill` and `stroke` of the SVG element `element` name.
fn style_reference_atoms(host: &DocumentHost, element: NodeRef, style: Option<ComputedValuesView<'_>>) -> [u32; 4] {
    let class_id = element.class_id();
    // NB: A <clipPath> is clipped by the clipping path its own clip-path references.
    //     https://drafts.fxtf.org/css-masking/#ClipPathElement
    if class_id == NodeClassId::SVGClipPathElement {
        let [_, clip_path, _, _] = style_reference_urls(style);
        return [0, reference_fragment_atom(host, clip_path), 0, 0];
    }
    if !class_id.is_a(NodeClassId::SVGGraphicsElement) {
        return [0; 4];
    }
    style_reference_urls(style).map(|url| reference_fragment_atom(host, url))
}

/// Whether the resources the styles `old` and `new` of an SVG element name differ.
fn style_references_differ(old: ComputedValuesView<'_>, new: Option<ComputedValuesView<'_>>) -> bool {
    if let Some(new) = new
        && std::ptr::eq(old.mask(), new.mask())
        && std::ptr::eq(old.inherited_svg(), new.inherited_svg())
    {
        return false;
    }
    style_reference_urls(Some(old)) != style_reference_urls(new)
}

/// Writes the atoms of the resources the style of the SVG element `element` names into `facts`.
pub(crate) fn write_style_reference_facts(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    facts: &mut FfiSvgAttributeFacts,
) {
    let read = element.read(main_thread);
    let style = read.as_element().and_then(|element| element.installed_style());
    let [mask, clip_path, fill, stroke] =
        style_reference_atoms(host, element, style.map(|record| record.computed_values()));
    facts.mask_reference_atom = mask;
    facts.clip_path_reference_atom = clip_path;
    facts.fill_reference_atom = fill;
    facts.stroke_reference_atom = stroke;
}

/// Publishes the resources the style of the SVG element `element` names, and answers whether they differ from those
/// the style it held before, `old`, named, where it held one. Republished on its own when an element's style record is
/// replaced: the presentation attributes it sits beside are unchanged, and parsing all of them again for four names
/// would make every style change on every SVG element pay for it.
///
/// # Safety
///
/// `host` must be the host of the element's document, the element must be a live SVG element with a style node, `old`
/// must be live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_publish_style_references(
    host: &DocumentHost,
    element: &NodeCell,
    old: Option<&StyleRecordGroups>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    let read = element.read(&main_thread);
    let style_node = read
        .core()
        .style_node_id()
        .expect("a published SVG element has a style node");
    let style = read
        .as_element()
        .and_then(|element| element.installed_style())
        .map(|record| record.computed_values());
    set_svg_style_references(host, style_node, style_reference_atoms(host, element, style));
    old.is_some_and(|old| style_references_differ(ComputedValuesView::of_record_groups(old), style))
}
