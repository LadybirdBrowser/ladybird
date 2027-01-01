/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The boxes that show content navigables: what they paint, and where the viewport of a content navigable lies in the
//! documents around its container, up to the local root, the outermost navigable around it whose document this process
//! hosts.

use super::navigable::LocalNavigableRef;
use super::navigable_container::{
    ReportedContentNavigableViewport, composited_context_of_content_navigable, content_navigable,
    for_each_navigable_container_in, is_in_hidden_container, natural_size_of_shown_content_document, node_navigable,
    report_rendering_displayed, report_used_color_scheme, report_viewport, zoom_of_content_navigable,
};
use crate::css::color_resolution::PREFERRED_COLOR_SCHEME_DARK;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize, CssPixels};
use crate::css::style::sheet_input::host_if_made;
use crate::dom::bindings::{OnMainThread, OnMainThreadByContract, main_thread_and_node};
use crate::dom::cssom_view::{forced_read, layout_node, page_scales, viewport_mapping_of, viewport_rect};
use crate::dom::document::layout_is_up_to_date;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::intersection_observation_facts;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::visual_viewport::map_from_layout_viewport;
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::painting::hit_test::to_css_point;
use crate::painting::host::NavigableContainerPaintFacts;
use crate::painting::paint_changes::set_navigable_container_paint_facts;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_geometry::{content_navigable_rect_or_default, page_rect};
use crate::painting::space::{PageRect, PlacedContext};
use crate::painting::viewport_mapping::{ResolvedViewportMapping, ViewportSpace};
use crate::painting::visual_context::ClipBehavior;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

/// The box of a navigable container that shows its content navigable.
struct ContainerBox {
    host: &'static DocumentHost,
    slot: NodeSlotId,
    /// From the boxes of the container's document to the viewport of that.
    mapping: ResolvedViewportMapping,
    /// The size of the viewport of the container's document.
    document_viewport_size: CssPixelSize,
    /// Where the viewport of the content navigable lies on the page of the container's document. It covers the content
    /// box, but for an embed or object element whose object-fit fits an <svg> document into that.
    content_viewport: CssPixelRect,
    /// How many CSS pixels of the container's document a CSS pixel of the content navigable is.
    content_zoom: f64,
}

/// `rect` with its location and size multiplied by `scale`.
fn scaled(rect: CssPixelRect, scale: f64) -> CssPixelRect {
    let [x, y, width, height] = [rect.x, rect.y, rect.width, rect.height].map(|length| length.scaled(scale));
    CssPixelRect::new(x, y, width, height)
}

/// The host and row of the box of `container` that shows its content navigable, if it has one.
fn viewport_box(main_thread: &MainThread<'_>, container: NodeRef) -> Option<(&'static DocumentHost, NodeSlotId)> {
    let host = host_if_made(container.document())?;
    let slot = layout_node(main_thread, host, container)?;
    let shows_content_navigable = host.read_rows(forced_read(), false, |rows| {
        rows.paintable_row_is_populated(slot)
            && rows.node_kind_if_live(slot) == Some(NodeKind::NavigableContainerViewport)
    });
    shows_content_navigable.then_some((host, slot))
}

impl ContainerBox {
    fn of(main_thread: &MainThread<'_>, container: NodeRef) -> Option<Self> {
        let document = container.document();
        let (host, slot) = viewport_box(main_thread, container)?;
        let natural_size = natural_size_of_shown_content_document(container).unwrap_or_default();
        let content_viewport = host.read_rows(forced_read(), false, |rows| {
            content_navigable_rect_or_default(rows, slot, &natural_size).on_page()
        });
        Some(Self {
            host,
            slot,
            mapping: viewport_mapping_of(main_thread, host, document),
            document_viewport_size: viewport_rect(document).size(),
            content_viewport,
            content_zoom: zoom_of_content_navigable(container),
        })
    }

    /// Maps `rect` from the viewport of the content navigable to that of the container's document. The transforms above
    /// the container apply to the one viewport as they do to the container.
    fn to_document_viewport(&self, rect: CssPixelRect, space: ViewportSpace) -> CssPixelRect {
        let rect = PageRect::new(scaled(rect, self.content_zoom).translated_by(self.content_viewport.location()));
        self.host.read_rows(forced_read(), false, |rows| {
            self.mapping.mapping().rect_to_viewport(rows, self.slot, rect, space)
        })
    }

    /// The bounding box, in the viewport of the content navigable, of `rect` in the viewport of the container's
    /// document.
    fn to_content_viewport(&self, rect: CssPixelRect, space: ViewportSpace) -> CssPixelRect {
        let corners = self.host.read_rows(forced_read(), false, |rows| {
            let context = PlacedContext::of_box(rows, self.slot);
            corners_of(rect).map(|corner| {
                self.mapping
                    .mapping()
                    .point_to_page(context, corner, space, ClipBehavior::Ignore)
                    .map_or(corner, to_css_point)
            })
        });
        let origin = self.content_viewport.location();
        scaled(
            bounds_of(corners).translated(-origin.x, -origin.y),
            1.0 / self.content_zoom,
        )
    }

    /// The part of the content box that the viewport of the container's document and the clips above the container
    /// leave, in that viewport.
    fn visible_part_of_content_box(&self, space: ViewportSpace) -> CssPixelRect {
        let mapping = self.mapping.mapping();
        let viewport = CssPixelRect::from_location_and_size(CssPixelPoint::default(), self.document_viewport_size);
        self.host.read_rows(forced_read(), false, |rows| {
            let content_box = mapping.rect_to_viewport(rows, self.slot, page_rect(rows, self.slot), space);
            mapping.visible_rect_in_ancestor(
                rows,
                self.slot,
                content_box.intersected(viewport),
                NodeSlotId::INVALID,
                space,
                |clip| clip,
            )
        })
    }
}

fn corners_of(rect: CssPixelRect) -> [CssPixelPoint; 4] {
    [
        CssPixelPoint::new(rect.left(), rect.top()),
        CssPixelPoint::new(rect.right(), rect.top()),
        CssPixelPoint::new(rect.left(), rect.bottom()),
        CssPixelPoint::new(rect.right(), rect.bottom()),
    ]
}

fn bounds_of([first, rest @ ..]: [CssPixelPoint; 4]) -> CssPixelRect {
    let (mut min, mut max) = (first, first);
    for point in rest {
        min = CssPixelPoint::new(min.x.min(point.x), min.y.min(point.y));
        max = CssPixelPoint::new(max.x.max(point.x), max.y.max(point.y));
    }
    CssPixelRect::new(min.x, min.y, max.x - min.x, max.y - min.y)
}

/// `rect`, in the layout viewport of the active document of `navigable`, in that of its local root, or none where a box
/// between them is not rendered.
fn to_local_root_viewport(
    main_thread: &MainThread<'_>,
    navigable: LocalNavigableRef,
    rect: CssPixelRect,
) -> Option<CssPixelRect> {
    let mut navigable = navigable;
    let mut corners = corners_of(rect);
    while let Some(parent) = navigable.local_parent() {
        let container = ContainerBox::of(main_thread, navigable.container()?)?;
        corners = corners.map(|corner| {
            let corner = CssPixelRect::from_location_and_size(corner, CssPixelSize::default());
            container
                .to_document_viewport(corner, ViewportSpace::LayoutViewport)
                .location()
        });
        navigable = parent;
    }
    Some(bounds_of(corners))
}

/// Maps `rect`, in the layout viewport of the active document of `navigable`, to where the page shows it: to the visual
/// viewport of its local root. A rect that is not rendered keeps its size, and lies at the origin.
pub(super) fn map_rect_to_page(
    main_thread: &MainThread<'_>,
    navigable: LocalNavigableRef,
    rect: CssPixelRect,
) -> CssPixelRect {
    let Some(mapped) = to_local_root_viewport(main_thread, navigable, rect) else {
        return CssPixelRect::from_location_and_size(CssPixelPoint::default(), rect.size());
    };
    match navigable.local_root().active_document() {
        Some(document) => map_from_layout_viewport(OnMainThreadByContract::of(main_thread), document.cell(), mapped),
        None => mapped,
    }
}

/// Has the box of each navigable container in `document` paint what its content navigable composites, and returns
/// whether any of them composites something.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_update_paint_facts_of_navigable_containers(document: EntryNode<'_>) -> bool {
    let (mut main_thread, document) = document.enter();
    let mut any_has_composited_context = false;
    // NB: A container that lost its content navigable can keep its box for a while, and has to stop painting that.
    for_each_navigable_container_in(&mut main_thread, document, |main_thread, container| {
        let Some((host, slot)) = viewport_box(main_thread, container) else {
            return;
        };
        let composited_context_id = composited_context_of_content_navigable(main_thread, container);
        any_has_composited_context |= composited_context_id.is_some();
        // NB: Where the facts changed, the container's paint cache goes with them.
        set_navigable_container_paint_facts(
            host,
            slot,
            NavigableContainerPaintFacts {
                composited_context_id,
                natural_size: natural_size_of_shown_content_document(container).unwrap_or_default(),
            },
        );
    });
    any_has_composited_context
}

/// Reports what the UI process has to know of the viewport of each content navigable in `document`: it routes input
/// over a navigable that another process hosts by the rect of its viewport in that of the local root, and tells that
/// navigable the part of it that the top-level viewport shows.
pub(crate) fn report_content_navigable_viewports(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // NB: A hit test records the display list of its own document only, so another document under the same local root
    //     may still be waiting for layout. Its containers report on the next rendering update, which lays out every
    //     document before it records.
    if !layout_is_up_to_date(document) {
        return;
    }
    for_each_navigable_container_in(main_thread, document, report_content_navigable_viewport);
}

/// Reports the viewport of the content navigable of `container` without waiting for the next rendering update, so that
/// the process hosting the content hit tests the input it is about to get in the viewport the page has laid out.
pub fn report_viewport_ahead_of_input(cx: impl OnMainThread, container: &NodeCell) {
    let (mut main_thread, container) = main_thread_and_node(cx, container);
    if layout_is_up_to_date(container.document()) {
        report_content_navigable_viewport(&mut main_thread, container);
    }
}

/// Whether the used color scheme of `container` is dark, as its document last laid it out, or none where it has no box.
fn used_color_scheme_is_dark(main_thread: &MainThread<'_>, container: NodeRef) -> Option<bool> {
    let host = host_if_made(container.document())?;
    let slot = layout_node(main_thread, host, container)?;
    host.read_rows(forced_read(), false, |rows| {
        Some(rows.node_style_if_live(slot)?.inherited_ui().color_scheme == PREFERRED_COLOR_SCHEME_DARK)
    })
}

/// Whether the canvas of the document that `container` shows, in a dark color scheme if `canvas_is_dark`, is opaque, as
/// the used color scheme of the container is the other one.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_navigable_container_has_opaque_canvas(
    container: EntryNode<'_>,
    canvas_is_dark: bool,
) -> bool {
    let (main_thread, container) = container.enter();
    used_color_scheme_is_dark(&main_thread, container).is_some_and(|is_dark| is_dark != canvas_is_dark)
}

fn report_content_navigable_viewport(main_thread: &mut MainThread<'_>, container: NodeRef) {
    if content_navigable(container).is_none() {
        return;
    }
    let document = container.document();
    if let Some(is_dark) = used_color_scheme_is_dark(main_thread, container) {
        report_used_color_scheme(main_thread, container, is_dark);
    }

    // The content navigable's viewport keeps its size under the transforms above the container. Those place its origin
    // in the viewport of the local root through the viewports of the documents between them, each of which shows only
    // part of it.
    let space = ViewportSpace::VisualViewport;
    let Some(container_box) = ContainerBox::of(main_thread, container) else {
        report_rendering_displayed(main_thread, container, false);
        return;
    };
    let viewport_size = container_box.content_viewport.size();
    let content_zoom = container_box.content_zoom;
    let mut origin = container_box.to_document_viewport(CssPixelRect::default(), space);
    let mut visible = container_box.visible_part_of_content_box(space);
    let mut boxes = vec![container_box];
    let Some(mut navigable) = node_navigable(document) else {
        return;
    };
    while let Some(parent) = navigable.local_parent() {
        let Some(ancestor) = navigable.container() else {
            return;
        };
        if !layout_is_up_to_date(ancestor.document()) {
            return;
        }
        let Some(ancestor_box) = ContainerBox::of(main_thread, ancestor) else {
            report_rendering_displayed(main_thread, container, false);
            return;
        };
        origin = ancestor_box.to_document_viewport(origin, space);
        visible = ancestor_box
            .to_document_viewport(visible, space)
            .intersected(ancestor_box.visible_part_of_content_box(space));
        boxes.push(ancestor_box);
        navigable = parent;
    }

    // The local root itself shows only what the top-level viewport shows of it.
    if let Some(local_root_document) = navigable.active_document()
        && let Some(intersection) = intersection_observation_facts(main_thread, local_root_document, None)
            .0
            .viewport_intersection()
    {
        visible = visible.intersected(intersection);
    }

    // The visible part is the content's to intersect with, so it goes back through the transforms into its viewport.
    for container_box in boxes.iter().rev() {
        visible = container_box.to_content_viewport(visible, space);
    }
    let viewport = CssPixelRect::from_location_and_size(CssPixelPoint::default(), viewport_size);
    let viewport = scaled(viewport, 1.0 / content_zoom);
    let visible = visible.intersected(viewport);
    let displayed = !visible.is_empty() && !is_in_hidden_container(main_thread, Some(container));
    report_rendering_displayed(main_thread, container, displayed);

    // The report is in the device pixels the content is laid out in, so a change of zoom level reports again.
    let device_pixels_per_css_pixel = page_scales(document).device_pixels_per_css_pixel;
    let in_device_pixels = |length: CssPixels, scale: f64| (length.to_double() * scale) as i32;
    let content_scale = device_pixels_per_css_pixel * content_zoom;
    // NB: The origin is in the viewport of the local root, whose CSS pixels no container zooms.
    let local_root_scale = navigable
        .active_document()
        .map_or(device_pixels_per_css_pixel, |document| {
            page_scales(document).device_pixels_per_css_pixel
        });
    let viewport = ReportedContentNavigableViewport {
        rect: [
            in_device_pixels(origin.x, local_root_scale),
            in_device_pixels(origin.y, local_root_scale),
            in_device_pixels(viewport_size.width, device_pixels_per_css_pixel),
            in_device_pixels(viewport_size.height, device_pixels_per_css_pixel),
        ],
        intersection: [visible.x, visible.y, visible.width, visible.height]
            .map(|length| in_device_pixels(length, content_scale)),
    };
    report_viewport(main_thread, container, viewport);
}
