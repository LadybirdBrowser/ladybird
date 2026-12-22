/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The resources an SVG element's style names, which the layout tree
//! build resolves through the id index of the document.

use crate::css::computed_value_types::{ComputedSvgPaint, SVG_PAINT_URL};
use crate::css::computed_value_views::{ComputedValuesView, StyleRecordGroups};
use crate::css::style::host_atoms;
use crate::css::style::index::StyleAtomID;
use crate::css::style::tree::StyleNodeID;
use crate::css::style_value::{RetainedString, StyleValueData};
use crate::dom::hooks::encoding_parse_url;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::speculative_html_parser::document_url;
use crate::layout::layout_changes::{set_css_box_mask_layer_references, set_svg_style_references};
use crate::layout::svg_formatting_context::SvgAttributeFacts;
use crate::painting::style_queries::{SEPARATOR_COMMA, handle_value};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use crate::svg::referrers::set_referenced_marker_ids;
use liburl_rust::url::ExcludeFragment;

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

/// The URLs an SVG element's style names, read from the record's groups rather than through a
/// materialized view: this runs for every SVG graphics element whose style record is replaced, and pinning a record to
/// look at these properties is most of the cost of looking at them.
fn style_reference_urls(style: Option<ComputedValuesView<'_>>, markable: bool) -> [Option<&RetainedString>; 7] {
    let Some(style) = style else {
        return [None; 7];
    };
    let mask = style.mask();
    let svg = style.inherited_svg();
    let marker_url = |value| {
        if markable {
            handle_value(value).and_then(url_of)
        } else {
            None
        }
    };
    [
        handle_value(&mask.mask_image).map(first_comma_item).and_then(url_of),
        handle_value(&mask.clip_path).and_then(url_of),
        paint_url(&svg.fill),
        paint_url(&svg.stroke),
        marker_url(&svg.marker_start),
        marker_url(&svg.marker_mid),
        marker_url(&svg.marker_end),
    ]
}

/// https://svgwg.org/svg2-draft/painting.html#VertexMarkerProperties
/// AD-HOC: SVG 2 applies markers to all shapes. Match other browsers by supporting them only on lines,
///         polylines, polygons and paths.
fn is_markable(class_id: NodeClassId) -> bool {
    matches!(
        class_id,
        NodeClassId::SVGLineElement
            | NodeClassId::SVGPolylineElement
            | NodeClassId::SVGPolygonElement
            | NodeClassId::SVGPathElement
    )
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
/// The fragment is the text after the first `#` of the URL as written, with no base-URL resolution, so
/// `url(other.svg#shape)` names `#shape` in this document.
// FIXME: Complete and use the entire URL, not just the fragment.
fn reference_fragment_atom(host: &DocumentHost, url: Option<&RetainedString>) -> u32 {
    let Some(url) = url else {
        return 0;
    };
    let mut units = Vec::new();
    url.units().append_to(&mut units);
    reference_fragment_atom_of_units(host, &units)
}

fn reference_fragment_atom_of_units(host: &DocumentHost, units: &[u16]) -> u32 {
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

/// The atoms of the masks that the mask layers of the CSS box of `element` name, one per layer, or 0 for a layer that
/// names no mask in the element's document. Empty unless the box has more than one mask layer and one of them names a
/// mask by URL: a lone mask layer is published as the mask reference of [`set_svg_style_references`].
///
/// # Safety
///
/// `host` must be the host of the element's document, and the call must be made on the main thread.
pub(crate) unsafe fn css_box_mask_layer_reference_atoms(host: &DocumentHost, element: StyleNodeID) -> Box<[u32]> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let Some(node) = host.engine_memo().style_nodes.node(element) else {
        return Box::default();
    };
    mask_layer_reference_atoms(&mut main_thread, host, node)
}

/// See [`css_box_mask_layer_reference_atoms`].
fn mask_layer_reference_atoms(main_thread: &mut MainThread<'_>, host: &DocumentHost, node: NodeRef) -> Box<[u32]> {
    let urls: Vec<Option<Vec<u16>>> = {
        let read = node.read(main_thread);
        let Some(style) = read
            .as_element()
            .and_then(|element| element.installed_style())
            .map(|record| record.computed_values())
        else {
            return Box::default();
        };
        let mask = style.mask();
        if !crate::painting::style_queries::is_multi_layer_mask_with_url(mask) {
            return Box::default();
        }
        let Some(value) = handle_value(&mask.mask_image) else {
            return Box::default();
        };
        crate::painting::style_queries::comma_items(value)
            .iter()
            .map(|item| {
                url_of(item).map(|url| {
                    let mut units = Vec::new();
                    url.units().append_to(&mut units);
                    units
                })
            })
            .collect()
    };
    let document = node.document();
    let document_url = document_url(document.cell());
    let document_url = document_url.serialize(ExcludeFragment::Yes);
    urls.into_iter()
        .map(|url| {
            let Some(url) = url else {
                return 0;
            };
            // NB: Only a mask in the element's own document can be referenced.
            let is_local = url.first() == Some(&u16::from(b'#'))
                || encoding_parse_url(main_thread, node, &ak::Utf16String::from_utf16(&url))
                    .is_some_and(|resolved| resolved.serialize(ExcludeFragment::Yes) == document_url);
            if !is_local {
                return 0;
            }
            reference_fragment_atom_of_units(host, &url)
        })
        .collect()
}

/// The atoms of the resources the SVG element `element` names in its style.
fn style_reference_atoms(host: &DocumentHost, element: NodeRef, style: Option<ComputedValuesView<'_>>) -> [u32; 7] {
    let class_id = element.class_id();
    // NB: A <clipPath> is clipped by the clipping path its own clip-path references.
    //     https://drafts.fxtf.org/css-masking/#ClipPathElement
    if class_id == NodeClassId::SVGClipPathElement {
        let [_, clip_path, ..] = style_reference_urls(style, false);
        let clip_path = reference_fragment_atom(host, clip_path);
        return [0, clip_path, 0, 0, 0, 0, 0];
    }
    if !class_id.is_a(NodeClassId::SVGGraphicsElement) {
        return [0; 7];
    }
    let markable = is_markable(class_id);
    style_reference_urls(style, markable).map(|url| reference_fragment_atom(host, url))
}

/// Notes the marker IDs that the atoms `atoms` of the resources the style of the SVG element `element` names hold.
fn note_referenced_marker_ids(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    atoms: [u32; 7],
) {
    if !is_markable(element.class_id()) || !element.is_connected() {
        return;
    }
    // NB: Keep clients of unresolved IDs too, so inserting the first matching marker rebuilds its clients.
    let [.., start, mid, end] = atoms;
    let ids = [start, mid, end].map(|atom| {
        (atom != 0).then(|| {
            let raw = host
                .style_atoms()
                .local_raw_of(StyleAtomID(atom))
                .expect("marker IDs are interned from fly strings");
            // SAFETY: The host retains the interned names for the duration of the call.
            unsafe { ak::Utf16FlyString::from_raw_borrowed(raw) }
        })
    });
    set_referenced_marker_ids(main_thread, element, ids);
}

/// Whether the resources the styles `old` and `new` of an SVG element name differ.
fn style_references_differ(element: NodeRef, old: ComputedValuesView<'_>, new: Option<ComputedValuesView<'_>>) -> bool {
    if let Some(new) = new
        && std::ptr::eq(old.mask(), new.mask())
        && std::ptr::eq(old.inherited_svg(), new.inherited_svg())
    {
        return false;
    }
    let markable = is_markable(element.class_id());
    fn mask_layer_urls(style: Option<ComputedValuesView<'_>>) -> Vec<Option<&RetainedString>> {
        style
            .and_then(|style| handle_value(&style.mask().mask_image))
            .map(|value| {
                crate::painting::style_queries::comma_items(value)
                    .iter()
                    .map(|item| url_of(item))
                    .collect()
            })
            .unwrap_or_default()
    }
    style_reference_urls(Some(old), markable) != style_reference_urls(new, markable)
        || mask_layer_urls(Some(old)) != mask_layer_urls(new)
}

/// Writes the atoms of the resources the style of the SVG element `element` names into `facts`.
pub(crate) fn write_style_reference_facts(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    facts: &mut SvgAttributeFacts,
) {
    let read = element.read(main_thread);
    let style = read.as_element().and_then(|element| element.installed_style());
    let style = style.map(|record| record.computed_values());
    let atoms = style_reference_atoms(host, element, style);
    let mut references = *facts.style_references();
    [
        references.mask_reference_atom,
        references.clip_path_reference_atom,
        references.fill_reference_atom,
        references.stroke_reference_atom,
        references.marker_start_reference_atom,
        references.marker_mid_reference_atom,
        references.marker_end_reference_atom,
    ] = atoms;
    facts.set_style_references(references);
    note_referenced_marker_ids(main_thread, host, element, atoms);
}

/// Publishes the resources the style of the SVG element `element` names, and answers whether they differ from those
/// the style it held before, `old`, named, where it held one. Republished on its own when an element's style record is
/// replaced: the presentation attributes it sits beside are unchanged, and parsing all of them again for these names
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
    let mut main_thread = unsafe { main_thread() };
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
    let mut atoms = style_reference_atoms(host, element, style);
    let differ =
        old.is_some_and(|old| style_references_differ(element, ComputedValuesView::of_record_groups(old), style));
    // NB: An outermost svg element is a CSS box to its mask, so its mask layers name masks as a CSS box's do.
    let mask_layer_references = if element.class_id() == NodeClassId::SVGSVGElement
        && crate::dom::svg_graphics_element::owner_svg_element(element).is_none()
    {
        mask_layer_reference_atoms(&mut main_thread, host, element)
    } else {
        Box::default()
    };
    if !mask_layer_references.is_empty() {
        atoms[0] = 0;
    }
    set_svg_style_references(host, style_node, atoms);
    // Only an <svg> can have published CSS box mask layers. A nested <svg> still needs to clear the
    // layers it may have published while it was outermost.
    if element.class_id() == NodeClassId::SVGSVGElement {
        set_css_box_mask_layer_references(host, style_node, mask_layer_references);
    }
    note_referenced_marker_ids(&mut main_thread, host, element, atoms);
    differ
}
