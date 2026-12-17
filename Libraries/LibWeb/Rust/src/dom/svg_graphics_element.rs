/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the SVGGraphicsElement methods read from the boxes of SVG elements: their bounding boxes and the matrices that
//! map their coordinate systems.
//! https://svgwg.org/svg2-draft/types.html#InterfaceSVGGraphicsElement

use crate::stage::OnMainThread;
use libgfx_rust::{AffineTransform, FloatRect, multiply_affine, scale_matrix};

use crate::dom::cssom_view::{forced_read, host_of, layout_node};
use crate::dom::hooks::{self, GeometryRead};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::layout::node_data::NodeKind;
use crate::layout::svg_formatting_context::FfiAffineTransform;
pub use crate::layout::svg_formatting_context::FfiSvgTextCharacterCell;
use crate::painting::paint_read::GeometryRead as _;
use crate::painting::paintable_geometry::{
    absolute_rect_or_default, committed_svg_geometry, committed_svg_text_character_cells,
    committed_svg_viewport_transform,
};
use crate::painting::viewport_mapping::{ViewportSpace, resolved_viewport_mapping};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The element of the parent of `node`, or the host of the shadow root that is its parent.
fn parent_or_shadow_host_element(node: NodeRef) -> Option<NodeRef> {
    let parent = node.parent()?;
    if parent.is_element() {
        return Some(parent);
    }
    if parent.is_shadow_root() {
        return parent.host();
    }
    None
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGElement__ownerSVGElement
pub(crate) fn owner_svg_element(element: NodeRef) -> Option<NodeRef> {
    // The ownerSVGElement IDL attribute represents the nearest ancestor ‘svg’ element.
    // On getting ownerSVGElement, the nearest ancestor ‘svg’ element is returned;
    // if the current element is the outermost svg element, then null is returned.
    if element.class_id().is_a(NodeClassId::SVGSVGElement) {
        let parent = element.parent()?;
        if parent.class_id().is_a(NodeClassId::SVGForeignObjectElement) {
            return None;
        }
        // NB: A shadow root belonging to a use element is the only non-SVG parent node for which we are not the
        //     outermost svg element.
        if parent.is_shadow_root() {
            if !parent
                .host()
                .is_some_and(|host| host.class_id().is_a(NodeClassId::SVGUseElement))
            {
                return None;
            }
        } else if !parent.class_id().is_a(NodeClassId::SVGElement) {
            return None;
        }
    }
    core::iter::successors(parent_or_shadow_host_element(element), |&element| {
        parent_or_shadow_host_element(element)
    })
    .find(|element| element.class_id().is_a(NodeClassId::SVGSVGElement))
}

/// The nearest ancestor svg element of the SVG element `element`, see owner_svg_element(), for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_owner_svg_element(element: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The ancestor is live as long as the element is.
    owner_svg_element(element).map(|owner| unsafe { &*core::ptr::from_ref(owner.cell()) })
}

/// https://svgwg.org/svg2-draft/struct.html#TermOutermostSVGElement
pub(crate) fn outermost_svg_element(element: NodeRef) -> Option<NodeRef> {
    // The furthest ‘svg’ ancestor element that remains in the current SVG document fragment.
    let this = element.class_id().is_a(NodeClassId::SVGSVGElement).then_some(element);
    core::iter::successors(owner_svg_element(element), |&ancestor| owner_svg_element(ancestor))
        .last()
        .or(this)
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGElement__viewportElement
pub(crate) fn viewport_element(element: NodeRef) -> Option<NodeRef> {
    core::iter::successors(element.parent(), |&node| node.parent_or_shadow_host()).find(|node| {
        // https://svgwg.org/svg2-draft/coords.html#EstablishingANewSVGViewport
        // The following elements establish new SVG viewports:
        // - The ‘svg’ element
        // - A ‘symbol’ element that is instanced by a ‘use’ element.
        node.class_id().is_a(NodeClassId::SVGSVGElement) || node.class_id().is_a(NodeClassId::SVGSymbolElement)
    })
}

/// What getBBox() answers.
#[derive(Clone, Copy, Debug)]
pub enum BoundingBox {
    /// The bounding box, in the user coordinate system of the element.
    Rect(FloatRect),
    /// The element is not rendered, and its geometry is not computable.
    NotComputable,
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGraphicsElement__getBBox
fn bounding_box(main_thread: &mut MainThread<'_>, element: NodeRef) -> BoundingBox {
    let zero = BoundingBox::Rect(FloatRect::default());

    // FIXME: It should be possible to compute this without layout updates. The bounding box is within the
    //        SVG coordinate space (before any viewbox or other transformations), so it should be possible to
    //        calculate this from SVG geometry without a full layout tree (at least for simple cases).
    //        See: https://svgwg.org/svg2-draft/coords.html#BoundingBoxes
    hooks::prepare_geometry_read(main_thread, element, GeometryRead::SVGGraphicsElementGetBBox);
    let Some(host) = host_of(main_thread, element) else {
        return zero;
    };
    let Some(slot) = layout_node(main_thread, host, element) else {
        return zero;
    };

    let is_svg_svg_element = element.class_id().is_a(NodeClassId::SVGSVGElement);
    let owner_svg_element = owner_svg_element(element);
    let owner_slot = owner_svg_element.and_then(|owner| layout_node(main_thread, host, owner));
    host.read_rows(forced_read(), false, |rows| {
        if owner_svg_element.is_some() {
            let is_rendered = |slot: Option<_>| slot.is_some_and(|slot| rows.paintable_row_is_populated(slot));
            if !is_rendered(owner_slot) || !is_rendered(Some(slot)) {
                // Throw only for non-rendered *graphics* elements where geometry isn't computable
                // (e.g. elements inside <marker>, <pattern>, etc.).
                if is_svg_svg_element {
                    return zero;
                }
                return BoundingBox::NotComputable;
            }
        } else if !is_svg_svg_element {
            return zero;
        }

        // https://svgwg.org/svg2-draft/coords.html#BoundingBoxes
        // NB: Layout commits each element's object bounding box in its user coordinate system: a shape's path, the glyph
        //     cells of text, and for a container, including the outermost svg element, the union of its children's,
        //     each through the child's own transform. A foreign object's box comes from a layout of its own, which
        //     commits no SVG geometry; the box is its bounding box.
        let geometry = rows
            .paintable_row_is_populated(slot)
            .then(|| committed_svg_geometry(rows, slot))
            .flatten();
        if geometry.is_none() && owner_svg_element.is_none() {
            return zero;
        }
        let bounding_box = geometry.map_or_else(
            || {
                let rect = absolute_rect_or_default(rows, slot);
                FloatRect::new(
                    rect.x.to_float(),
                    rect.y.to_float(),
                    rect.width.to_float(),
                    rect.height.to_float(),
                )
            },
            |geometry| geometry.object_bounding_box,
        );
        // An element other than a shape or a container with a non-positive geometry dimension is not rendered and
        // therefore contributes an empty bounding box, regardless of its positioning rectangle's origin.
        let kind = rows.node_kind_if_live(slot);
        if kind != Some(NodeKind::SVGGeometryBox) && kind != Some(NodeKind::SVGGraphicsBox) && bounding_box.is_empty() {
            return zero;
        }
        BoundingBox::Rect(bounding_box)
    })
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGraphicsElement__getScreenCTM
fn screen_ctm(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<AffineTransform> {
    // 1. If the current element is not in the document, then return null.
    if !element.is_connected() {
        return None;
    }

    let facts = hooks::prepare_geometry_read(main_thread, element, GeometryRead::SVGGraphicsElementGetScreenCTM);

    // 2. If the current element is a non-rendered element, and the UA is not able to resolve the style of the element,
    //    then return null.
    //
    // NB: We currently require committed box data connected to the document's visual-context tree to compute this
    //     matrix. This also excludes geometry in resource-only subtrees such as masks, clip paths, and patterns.
    let host = host_of(main_thread, element)?;
    let slot = layout_node(main_thread, host, element)?;
    if !host.read_rows(forced_read(), false, |rows| rows.paintable_row_is_populated(slot)) || !facts.is_rendered {
        return None;
    }

    // 3. Let ctm be a matrix that transforms the coordinate space of the current element (including its transform
    //    property) to the coordinate space of the document's viewport.
    //
    // NB: An SVG viewport's current user coordinate system is the space produced by its viewBox transform, which is the
    //     coordinate system recorded for its descendants. Other graphics elements use their own accumulated context so
    //     their transform property is included exactly once.
    let device_scale = facts.device_pixels_per_css_pixel as f32;
    let read = host.begun_read_of_script_call(forced_read());
    let viewport_mapping = resolved_viewport_mapping(main_thread, host, read, device_scale);
    let spatial = host.read_rows(forced_read(), false, |rows| {
        if !rows.paintable_row_is_populated(slot) {
            return None;
        }
        let data = rows.paintable_data(slot);
        if !data.has_accumulated_visual_context {
            return None;
        }
        let visual_context = if committed_svg_viewport_transform(rows, slot).is_some() {
            data.accumulated_visual_context_for_descendants
        } else {
            data.accumulated_visual_context
        };
        Some(visual_context.spatial)
    })?;
    let ctm = viewport_mapping
        .mapping()
        .matrix_to_viewport(spatial, ViewportSpace::LayoutViewport);

    // NB: Accumulated visual-context matrices operate in device-pixel space. Conjugate the matrix by the device scale
    //     to expose CSS-pixel coordinates through the DOM API, then project any 3D transform onto the SVG plane.
    let css_to_device_scale = scale_matrix(device_scale, device_scale, device_scale);
    let device_to_css_scale = scale_matrix(1.0 / device_scale, 1.0 / device_scale, 1.0 / device_scale);
    let ctm = device_to_css_scale.multiplied(ctm).multiplied(css_to_device_scale);

    // 4. Return a newly created, detached DOMMatrix object that represents the same matrix as ctm.
    Some(ctm.flattened().extract_2d_affine())
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGraphicsElement__getCTM
fn ctm(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<AffineTransform> {
    // 1. If the current element is not in the document, then return null.
    if !element.is_connected() {
        return None;
    }

    hooks::prepare_geometry_read(main_thread, element, GeometryRead::SVGGraphicsElementGetCTM);

    // 2. If the current element is a non-rendered element, and the UA is not able to resolve the style of the element,
    //    then return null.
    // NB: We require committed box data for the current element and each of its ancestors up to the element ctm
    //     transforms to, which also excludes geometry in resource-only subtrees such as masks, clip paths, and patterns.
    let host = host_of(main_thread, element)?;
    let slot = layout_node(main_thread, host, element)?;

    // 3. Let ctm be a matrix determined based on what the current element is:
    // -> the current element is the outermost svg element
    //    ctm is a matrix that transforms the coordinate space of the ‘svg’ (including its transform property) to the
    //    coordinate space of the document's viewport. The matrix includes the transforms produced by the ‘viewBox’ and
    //    ‘preserveAspectRatio’ attributes, the transform property, and any transform due to currentScale and
    //    currentTranslate properties on the SVGSVGElement.
    // AD-HOC: Like Blink and WebKit, transform to the coordinate space of the svg element's SVG viewport instead, which
    //         leaves only the transform produced by the viewBox and preserveAspectRatio attributes. Gecko returns null.
    // -> any other element
    //    ctm is a matrix that transforms the coordinate space of the current element (including its transform property)
    //    to the coordinate space of its closest ancestor viewport-establishing element (also including its transform
    //    property).
    // NB: Like Blink and WebKit, the coordinate space of an svg element includes the transforms produced by its position
    //     and its viewBox attribute.
    let outermost_svg_element = outermost_svg_element(element);
    let target = if outermost_svg_element == Some(element) {
        Some(element)
    } else {
        viewport_element(element)
    };
    // NB: The boxes are compared by their rows, as an SVG element has one box.
    let outermost_slot = outermost_svg_element.and_then(|outermost| layout_node(main_thread, host, outermost));
    let target_slot = layout_node(main_thread, host, target?);

    host.read_rows(forced_read(), false, |rows| {
        if !rows.paintable_row_is_populated(slot) {
            return None;
        }
        let mut ctm = AffineTransform::identity();
        let mut node = Some(slot);
        loop {
            let current = node.filter(|&node| rows.paintable_row_is_populated(node))?;

            let viewport_transform = committed_svg_viewport_transform(rows, current).map(AffineTransform::from);
            let local_transform = if Some(current) == outermost_slot {
                viewport_transform.unwrap_or_default()
            } else {
                let element_transform = committed_svg_geometry(rows, current)
                    .map_or_else(AffineTransform::identity, |geometry| geometry.local_transform.into());
                match viewport_transform {
                    Some(viewport_transform) => {
                        let location = absolute_rect_or_default(rows, current);
                        multiply_affine(
                            element_transform.translated(location.x.to_float(), location.y.to_float()),
                            viewport_transform,
                        )
                    }
                    None => element_transform,
                }
            };
            ctm = multiply_affine(local_transform, ctm);

            if Some(current) == target_slot {
                // 4. Return a newly created, detached DOMMatrix object that represents the same matrix as ctm.
                return Some(ctm);
            }
            node = rows.node_parent_if_live(current);
        }
    })
}

/// The bounding box that getBBox() answers for `element`.
pub fn svg_graphics_element_get_b_box(cx: impl OnMainThread, element: &NodeCell) -> BoundingBox {
    let (mut main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    bounding_box(&mut main_thread, element)
}

/// The matrix that getScreenCTM() answers for `element`, if it answers one.
pub fn svg_graphics_element_get_screen_ctm(cx: impl OnMainThread, element: &NodeCell) -> Option<AffineTransform> {
    let (mut main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    screen_ctm(&mut main_thread, element)
}

/// The matrix that getCTM() answers for `element`, if it answers one.
pub fn svg_graphics_element_get_ctm(cx: impl OnMainThread, element: &NodeCell) -> Option<AffineTransform> {
    let (mut main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    ctm(&mut main_thread, element)
}

/// The glyph cell of every addressable character within the text content element `element`, one per code unit of the
/// character data in its subtree, in document order, as layout committed them. An element that isn't rendered has no
/// committed box, and so no cells at all.
/// https://svgwg.org/svg2-draft/text.html#TermAddressableCharacter
pub fn svg_text_content_element_character_cells(
    cx: impl OnMainThread,
    element: &NodeCell,
) -> Vec<FfiSvgTextCharacterCell> {
    let (mut main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    hooks::prepare_geometry_read(&mut main_thread, element, GeometryRead::SVGTextContentElementTextQuery);
    let Some(host) = host_of(&main_thread, element) else {
        return Vec::new();
    };
    let Some(slot) = layout_node(&main_thread, host, element) else {
        return Vec::new();
    };
    host.read_rows(forced_read(), false, |rows| {
        rows.paintable_row_is_populated(slot)
            .then(|| committed_svg_text_character_cells(rows, slot))
            .flatten()
            .map_or_else(Vec::new, |cells| cells.to_vec())
    })
}

/// Writes the matrix that getCTM() answers for `element` to `out`, for C++, if it answers one.
///
/// # Safety
///
/// The element must be a live SVG graphics element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_graphics_element_get_ctm(element: &NodeCell, out: &mut FfiAffineTransform) -> bool {
    // SAFETY: Guaranteed by the caller.
    let Some(ctm) =
        (unsafe { svg_graphics_element_get_ctm(crate::dom::bindings::OnMainThreadByContract::new(), element) })
    else {
        return false;
    };
    *out = ctm.into();
    true
}
