/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The resources an element's style names, which the layout tree build resolves through the id index of the document.

use crate::css::computed_value_types::{ComputedSvgPaint, SVG_PAINT_URL};
use crate::css::computed_value_views::{ComputedValuesView, StyleRecordGroups};
use crate::css::style::host_atoms;
use crate::css::style::index::StyleAtomID;
use crate::css::style::tree::StyleNodeID;
use crate::css::style_value::{RetainedString, StyleValueData};
use crate::dom::entry_node::EntryNode;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::speculative_html_parser::document_url;
use crate::layout::layout_changes::{
    set_css_box_mask_layer_references, set_pseudo_element_clip_path_references, set_svg_style_references,
};
use crate::layout::svg_formatting_context::SvgAttributeFacts;
use crate::painting::style_queries::{self, SEPARATOR_COMMA, handle_value, references_svg_resource};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use crate::svg::referrers::{ReferencingStyle, ResourceIds, set_referenced_resource_ids};
use liburl_rust::url::ExcludeFragment;
use smallvec::SmallVec;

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
    //     replaces with one U+FFFD each.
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

/// The URLs that the mask layers of a CSS box name, one per layer, or none for a layer that names no mask.
fn mask_layer_urls(style: Option<ComputedValuesView<'_>>) -> SmallVec<[Option<&RetainedString>; 1]> {
    style
        .and_then(|style| handle_value(&style.mask().mask_image))
        .map(|value| style_queries::comma_items(value).into_iter().map(url_of).collect())
        .unwrap_or_default()
}

fn units_of(url: Option<&RetainedString>) -> Option<Vec<u16>> {
    url.map(|url| {
        let mut units = Vec::new();
        url.units().append_to(&mut units);
        units
    })
}

/// The atoms of the resources that `urls`, URLs in the style of `element` or one of its pseudo-elements, name, or 0 for
/// one that names none in the element's document.
fn local_reference_atoms<const N: usize>(
    host: &DocumentHost,
    element: NodeRef,
    urls: SmallVec<[Option<Vec<u16>>; N]>,
) -> SmallVec<[u32; N]> {
    let mut url_of_document = None;
    urls.into_iter()
        .map(|url| {
            let Some(url) = url else {
                return 0;
            };
            // NB: Only a resource in the element's own document can be referenced.
            let is_local = url.first() == Some(&u16::from(b'#'))
                || element
                    .document_object()
                    .encoding_parse_url(url.as_slice())
                    .is_some_and(|resolved| {
                        let url_of_document =
                            url_of_document.get_or_insert_with(|| document_url(element.document().cell()));
                        resolved.serialize(ExcludeFragment::Yes) == url_of_document.serialize(ExcludeFragment::Yes)
                    });
            if !is_local {
                return 0;
            }
            reference_fragment_atom_of_units(host, &url)
        })
        .collect()
}

/// The atoms of the masks that the mask layers of the CSS box of `element` name, one per layer, or 0 for a layer that
/// names no mask in the element's document. Empty if none names a mask by URL.
fn mask_layer_reference_atoms(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
) -> SmallVec<[u32; 1]> {
    let urls: SmallVec<[Option<Vec<u16>>; 1]> = {
        let read = element.read(main_thread);
        let style = read
            .as_element()
            .and_then(|element| element.installed_style())
            .map(|record| record.computed_values());
        mask_layer_urls(style).into_iter().map(units_of).collect()
    };
    if urls.iter().all(Option::is_none) {
        return SmallVec::new();
    }
    local_reference_atoms(host, element, urls)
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

/// Notes the IDs that the atoms `atoms` of the resources that `style` of `element` names hold, 0 for no resource.
// NB: Clients of unresolved IDs are kept too, so inserting the first matching resource rebuilds its clients.
fn note_referenced_resource_ids(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    style: ReferencingStyle,
    atoms: impl IntoIterator<Item = u32>,
) {
    let ids = atoms
        .into_iter()
        .filter(|&atom| atom != 0)
        .map(|atom| {
            let raw = host
                .style_atoms()
                .local_raw_of(StyleAtomID(atom))
                .expect("the IDs of resources are interned from fly strings");
            // SAFETY: The host retains the interned names for the duration of the call.
            unsafe { ak::Utf16FlyString::from_raw_borrowed(raw) }
        })
        .collect();
    set_referenced_resource_ids(main_thread, element, style, ids);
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
    let [.., start, mid, end] = atoms;
    note_referenced_resource_ids(main_thread, host, element, ReferencingStyle::Element, [start, mid, end]);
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
    style_reference_urls(Some(old), markable) != style_reference_urls(new, markable)
        || mask_layer_urls(Some(old)) != mask_layer_urls(new)
}

/// An SVG element that has never published a resource atom has no old atoms to clear. Keep this
/// bit set once a resource is published, even if the element moves or loses its installed style.
fn should_publish_style_references(element: NodeRef, atoms: [u32; 7]) -> bool {
    const HAS_PUBLISHED_STYLE_REFERENCES: u8 = 1 << 0;
    let core = element
        .element_core()
        .expect("only an SVG element publishes SVG style references");
    if atoms != [0; 7] {
        core.set_class_state(core.class_state() | HAS_PUBLISHED_STYLE_REFERENCES);
        return true;
    }
    core.class_state() & HAS_PUBLISHED_STYLE_REFERENCES != 0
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
    if should_publish_style_references(element, atoms) {
        note_referenced_marker_ids(main_thread, host, element, atoms);
    }
}

/// Publishes the resources the style of the SVG element `element` names. Republished on its own when an element's style
/// record is replaced: the presentation attributes it sits beside are unchanged, and parsing all of them again for these
/// names would make every style change on every SVG element pay for it.
fn publish_svg_element_references(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    style_node: StyleNodeID,
) {
    let mut atoms = {
        let read = element.read(main_thread);
        let style = read
            .as_element()
            .and_then(|element| element.installed_style())
            .map(|record| record.computed_values());
        style_reference_atoms(host, element, style)
    };
    // Only an <svg> can have published CSS box mask layers. A nested <svg> still needs to clear the
    // layers it may have published while it was outermost.
    if element.class_id() == NodeClassId::SVGSVGElement {
        // NB: An outermost svg element is a CSS box to its mask, so its mask layers name masks as a CSS box's do, and a
        //     mask that is inserted later has to rebuild it as it does a CSS box.
        let mut mask_layers = if crate::dom::svg_graphics_element::owner_svg_element(element).is_none() {
            mask_layer_reference_atoms(main_thread, host, element)
        } else {
            SmallVec::new()
        };
        note_referenced_resource_ids(
            main_thread,
            host,
            element,
            ReferencingStyle::Element,
            mask_layers.iter().copied(),
        );
        if mask_layers.len() == 1 {
            mask_layers.clear();
        }
        if !mask_layers.is_empty() {
            atoms[0] = 0;
        }
        set_css_box_mask_layer_references(host, style_node, mask_layers.into_vec().into_boxed_slice());
    } else if !should_publish_style_references(element, atoms) {
        return;
    }
    set_svg_style_references(host, style_node, atoms);
    note_referenced_marker_ids(main_thread, host, element, atoms);
}

/// Publishes the masks and the clip path in the document that the CSS box of `element` names.
fn publish_css_box_references(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    style_node: StyleNodeID,
) {
    let clip_path = {
        let read = element.read(main_thread);
        let style = read
            .as_element()
            .and_then(|element| element.installed_style())
            .map(|record| record.computed_values());
        units_of(style.and_then(clip_path_url))
    };
    let [clip_path] = local_reference_atoms(host, element, SmallVec::from([clip_path]))[..] else {
        unreachable!("an atom is found for each URL")
    };
    let mut mask_layers = mask_layer_reference_atoms(main_thread, host, element);
    note_referenced_resource_ids(
        main_thread,
        host,
        element,
        ReferencingStyle::Element,
        mask_layers.iter().copied().chain([clip_path]),
    );
    // NB: A lone mask layer is published as the mask reference, and more than one as the references of the layers.
    let mut mask = 0;
    if let [lone_mask] = mask_layers[..] {
        mask = lone_mask;
        mask_layers.clear();
    }
    set_svg_style_references(host, style_node, [mask, clip_path, 0, 0, 0, 0, 0]);
    set_css_box_mask_layer_references(host, style_node, mask_layers.into_vec().into_boxed_slice());
}

fn clip_path_url(style: ComputedValuesView<'_>) -> Option<&RetainedString> {
    handle_value(&style.mask().clip_path).and_then(url_of)
}

/// Whether the masks or the clip paths that the styles `old` and `new` of a CSS box name differ.
fn css_box_references_differ(old: ComputedValuesView<'_>, new: Option<ComputedValuesView<'_>>) -> bool {
    // NB: Layout tells each mask box which layers paint it, so the URL a layer names matters at the layer's index.
    !new.is_some_and(|new| std::ptr::eq(old.mask(), new.mask()))
        && (clip_path_url(old) != new.and_then(clip_path_url) || mask_layer_urls(Some(old)) != mask_layer_urls(new))
}

/// Publishes the resources the style of `element` names, and answers whether they differ from those the style it held
/// before, `old`, named, where it held one.
///
/// # Safety
///
/// `host` must be the host of the element's document, the element must be a live element, with a style node if it has a
/// style, `old` must be live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_publish_style_references(
    host: &DocumentHost,
    element: EntryNode<'_>,
    old: Option<&StyleRecordGroups>,
) -> bool {
    let (mut main_thread, element) = element.enter();
    let class_id = element.class_id();
    let is_svg_element = class_id.is_a(NodeClassId::SVGElement);
    if is_svg_element && !class_id.is_a(NodeClassId::SVGGraphicsElement) && class_id != NodeClassId::SVGClipPathElement
    {
        return false;
    }
    let old = old.map(ComputedValuesView::of_record_groups);
    let differ = {
        let read = element.read(&main_thread);
        let style = read
            .as_element()
            .and_then(|element| element.installed_style())
            .map(|record| record.computed_values());
        let references_resource =
            |style: Option<ComputedValuesView<'_>>| style.is_some_and(|style| references_svg_resource(style.mask()));
        // OPTIMIZATION: Hardly any CSS box names a resource, and one that names none publishes none.
        if !is_svg_element && !references_resource(old) && !references_resource(style) {
            return false;
        }
        old.is_some_and(|old| {
            if is_svg_element {
                style_references_differ(element, old, style)
            } else {
                css_box_references_differ(old, style)
            }
        })
    };
    let Some(style_node) = element.read(&main_thread).core().style_node_id() else {
        // NB: The element left the tree, and what was published for its style node left with it.
        set_referenced_resource_ids(&mut main_thread, element, ReferencingStyle::Element, ResourceIds::new());
        return false;
    };
    if is_svg_element {
        publish_svg_element_references(&mut main_thread, host, element, style_node);
    } else {
        publish_css_box_references(&mut main_thread, host, element, style_node);
    }
    differ
}

/// Publishes the clip paths that `before` and `after`, the styles of the `::before` and `::after` of `element`, name,
/// after `old`, the style of one of them, was replaced. An SVG element has no box for them.
///
/// # Safety
///
/// `host` must be the host of the element's document, the element must be a live element, the styles must be live for the
/// call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_publish_pseudo_element_clip_paths(
    host: &DocumentHost,
    element: EntryNode<'_>,
    old: Option<&StyleRecordGroups>,
    before: Option<&StyleRecordGroups>,
    after: Option<&StyleRecordGroups>,
) {
    let [old, before, after] = [old, before, after]
        .map(|style| style.and_then(|style| clip_path_url(ComputedValuesView::of_record_groups(style))));
    if old.is_none() && before.is_none() && after.is_none() {
        return;
    }
    let (mut main_thread, element) = element.enter();
    if element.class_id().is_a(NodeClassId::SVGElement) {
        return;
    }
    let Some(style_node) = element.read(&main_thread).core().style_node_id() else {
        // NB: The element left the tree, and what was published for its style node left with it.
        set_referenced_resource_ids(
            &mut main_thread,
            element,
            ReferencingStyle::PseudoElements,
            ResourceIds::new(),
        );
        return;
    };
    let urls = SmallVec::from([units_of(before), units_of(after)]);
    let references = local_reference_atoms(host, element, urls).into_inner();
    let references = references.expect("an atom is found for each URL");
    note_referenced_resource_ids(
        &mut main_thread,
        host,
        element,
        ReferencingStyle::PseudoElements,
        references,
    );
    set_pseudo_element_clip_path_references(host, style_node, references);
}
