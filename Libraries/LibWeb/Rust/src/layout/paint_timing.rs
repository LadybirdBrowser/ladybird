/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What paint timing asks of the rows of a document once a rendering update painted it: whether a box is paintable,
//! and whether the document has a box that is paintable and contentful, or one that paints anything other than the
//! default background.
//! https://w3c.github.io/paint-timing/#paintable
//! https://w3c.github.io/paint-timing/#contentful

use super::node_data::{NodeKind, NodeSlotId};
use super::node_facts::kind_is_text;
use super::used_values::{FfiCssPixelPoint, FfiCssPixelRect};
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{line_style, visibility};
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use crate::css::style_value::{BackgroundSizePayload, StyleValueData};
use crate::dom::box_description::dom_node_of_row;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::painting::host::FfiLayerImageList;
use crate::painting::layer_image_paint_facts::LayerImagePaintFacts;
use crate::painting::paint_read::{GeometryRead, PaintRead, PaintSource};
use crate::painting::replaced_paint_facts::{ReplacedPaintFacts, VideoPaintFacts};
use crate::painting::style_queries::{comma_items, handle_value, is_abstract_image};
use crate::painting::viewport_mapping::resolved_viewport_mapping;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!();

/// What a document paints, as the reports of first paint and first contentful paint need to know it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FfiPaintedContent {
    pub has_non_default_content: bool,
    pub has_contentful_content: bool,
}

/// Whether a box is paintable, and of a text box that is not, whether its text is all white space, which it stays
/// until its data changes.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfiPaintTimingRowState {
    NotPaintable,
    Paintable,
    NotPaintableEmptyText,
}

/// A box paint timing asks about, and what it answers. For a text box, C++ names the style node of the element that
/// owns its text node, which is cleared where that element's text paints nothing that largest contentful paint counts,
/// and a paintable text box whose style node is kept gets its client rect.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiPaintTimingRow {
    pub row: NodeSlotId,
    pub state: FfiPaintTimingRowState,
    pub element_style_node: u32,
    pub client_rect: FfiCssPixelRect,
}

/// https://w3c.github.io/largest-contentful-paint/#sec-report-largest-contentful-paint
/// NB: This answers step 5.2 of computing a new largest contentful paint candidate for the element with the style node
///     `element_style_node`, which it skips where this is true.
fn text_is_invisible(
    rows: &PaintSource<'_>,
    snapshot: &super::row_reads::RowSnapshot,
    element_style_node: u32,
) -> bool {
    let Some(style_node) = crate::css::style::tree::StyleNodeID::from_raw(element_style_node) else {
        return false;
    };
    let Some(style) = snapshot
        .bound_row(style_node)
        .filter(|&row| snapshot.shell_facts(row).is_some())
        .and_then(|row| rows.node_style_if_live(row))
    else {
        return true;
    };
    // 2. If textNode has alpha channel value <=0 or opacity value <=0:
    let text = style.inherited_text();
    if text.color >> 24 == 0 || style.effects().opacity <= 0.0 {
        // 1. If textNode's text-shadow value is none, textNode's stroke-color value is transparent and textNode's
        //    stroke-image value is none, continue.
        // NB: The stroke of text is -webkit-text-stroke, which has no image, and paints nothing without a width.
        let stroke_is_transparent =
            text.webkit_text_stroke_width <= 0.0 || text.webkit_text_stroke_color.resolve(text.color) >> 24 == 0;
        return text.text_shadow.length == 0 && stroke_is_transparent;
    }
    false
}

/// https://w3c.github.io/paint-timing/#non-empty
fn is_non_empty(string: impl IntoIterator<Item = u16>) -> bool {
    // A DOMString is non-empty if it contains at least one character excluding document white space characters.
    string
        .into_iter()
        .any(|unit| !matches!(unit, 0x20 | 0x09 | 0x0a | 0x0d | 0x0c))
}

/// What the rows answer of whether a box is contentful, or what the DOM node it stands for has to answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Contentful {
    No,
    Yes,
    /// Whether the text of a text box is non-empty.
    Text,
    /// Whether the value of a text input is non-empty.
    InputValue,
    /// Whether an image box shows an available image.
    ShownImage,
}

/// https://w3c.github.io/paint-timing/#contentful-image
fn is_contentful_image(facts: Option<LayerImagePaintFacts>) -> bool {
    // A CSS image img is a contentful image when all of the following apply:
    // - img is url valued.
    // - img is available.
    // NB: Only url-valued images have decoded image data, once they are available, and only those have content.
    facts.is_some_and(|facts| facts.content != crate::painting::image_content::ImageContent::None)
}

/// Whether the used background-size of the background layer `layer_index` has a zero width or height.
fn background_size_is_empty(style: ComputedValuesView<'_>, layer_index: usize) -> bool {
    let Some(background_size) = handle_value(&style.background().background_size) else {
        return false;
    };
    let items = comma_items(background_size);
    if items.is_empty() {
        return false;
    }
    let StyleValueData::BackgroundSize(payload) = items[layer_index % items.len()] else {
        return false;
    };
    let BackgroundSizePayload { size_x, size_y } = &**payload;
    [size_x, size_y].into_iter().any(|size| {
        matches!(size.data(), StyleValueData::Length { value, .. } | StyleValueData::Percentage { value } if *value == 0.0)
    })
}

/// Whether the svg box `svg_box` has rendered descendants.
fn svg_has_rendered_descendants(rows: &PaintSource<'_>, svg_box: NodeSlotId) -> bool {
    let mut has_rendered_descendants = false;
    rows.for_each_node_in_layout_subtree_in_pre_order_with_pruning(svg_box, |row| {
        if row != svg_box
            && matches!(
                rows.node_kind_if_live(row),
                Some(
                    NodeKind::SVGGeometryBox
                        | NodeKind::SVGImageBox
                        | NodeKind::SVGTextBox
                        | NodeKind::SVGTextPathBox
                        | NodeKind::SVGForeignObjectBox
                )
            )
        {
            has_rendered_descendants = true;
        }
        !has_rendered_descendants
    });
    has_rendered_descendants
}

/// https://w3c.github.io/paint-timing/#contentful
/// NB: This answers the question for the box of an element, or for a text node's box, which stands for the element
///     the text node is a child of. Generated content has boxes of its own, so a pseudo-element's content is found
///     the same way as an element's.
/// NB: A box this can answer yes for must also make [`super::row_reads::RowSnapshot::any_row_may_be_contentful`] answer
///     yes, or observe an image.
fn contentful(
    rows: &PaintSource<'_>,
    row: NodeSlotId,
    kind: NodeKind,
    style: Option<ComputedValuesView<'_>>,
) -> Contentful {
    // An element target is contentful when one or more of the following apply:

    // - target has a text node child, representing non-empty text, and the node's used opacity is greater than zero.
    // NB: The opacity of the text node's ancestors is checked as part of whether it is paintable.
    if kind_is_text(kind) {
        return Contentful::Text;
    }
    let Some(style) = style else {
        return Contentful::No;
    };

    let from_box = match kind {
        // - target is a replaced element representing an available image.
        NodeKind::ImageBox | NodeKind::SVGImageBox => Contentful::ShownImage,
        // - target is a canvas with its context mode set to any value other than none.
        // NB: The output bitmap of an ImageBitmapRenderingContext is painted as the image of the canvas.
        NodeKind::CanvasBox => match rows.replaced_paint_facts(row) {
            Some(ReplacedPaintFacts::Canvas(facts)) if facts.has_context => Contentful::Yes,
            Some(ReplacedPaintFacts::Image(_)) => Contentful::Yes,
            _ => Contentful::No,
        },
        // - target is a video element that represents its poster frame or the first video frame and the frame is
        //   available.
        NodeKind::VideoBox => match rows.replaced_paint_facts(row) {
            Some(ReplacedPaintFacts::Video(VideoPaintFacts::VideoFrame(_) | VideoPaintFacts::PosterFrame(Some(_)))) => {
                Contentful::Yes
            }
            _ => Contentful::No,
        },
        // - target is an svg element with rendered descendants.
        NodeKind::SVGSVGBox if svg_has_rendered_descendants(rows, row) => Contentful::Yes,
        // - target is an input element with a non-empty value attribute.
        // NB: The value is what the control renders, which the value attribute only provides the default for.
        NodeKind::TextInputBox => Contentful::InputValue,
        _ => Contentful::No,
    };
    if from_box == Contentful::Yes {
        return from_box;
    }

    // - target has a background-image which is a contentful image, and its used background-size has non-zero width
    //   and height values.
    let background_image_count =
        handle_value(&style.background().background_image).map_or(0, |images| comma_items(images).len());
    for layer_index in 0..background_image_count {
        let facts = rows.layer_image_paint_facts(row, FfiLayerImageList::Background, layer_index as u32);
        if is_contentful_image(facts) && !background_size_is_empty(style, layer_index) {
            return Contentful::Yes;
        }
    }

    // - target has a border-image-source which is a contentful image, and its used border-image-width has non-zero
    //   value.
    // FIXME: Check the used border-image-width.
    if is_contentful_image(rows.layer_image_paint_facts(row, FfiLayerImageList::BorderImageSource, 0)) {
        return Contentful::Yes;
    }

    // - target is an originating element for a paintable pseudo-element that represents a contentful image or
    //   non-empty text.
    // NB: The boxes of a pseudo-element's generated content are checked like those of any element.

    from_box
}

/// AD-HOC: Whether the box paints something other than the default background, which is what first paint is about,
///         where it is not contentful.
fn paints_non_default_content(kind: NodeKind, style: ComputedValuesView<'_>) -> bool {
    // NB: The enclosing box of a paintable iframe counts towards first paint.
    if kind == NodeKind::NavigableContainerViewport || style.background_color() >> 24 != 0 {
        return true;
    }
    if handle_value(&style.background().background_image)
        .is_some_and(|images| comma_items(images).iter().any(|image| is_abstract_image(image)))
    {
        return true;
    }
    let border = style.border();
    [
        (&border.border_left, style.border_left_color()),
        (&border.border_top, style.border_top_color()),
        (&border.border_right, style.border_right_color()),
        (&border.border_bottom, style.border_bottom_color()),
    ]
    .into_iter()
    .any(|(side, color)| {
        side.width > CssPixels::default()
            && side.line_style != line_style::NONE
            && side.line_style != line_style::HIDDEN
            && color >> 24 != 0
    })
}

/// The style that decides whether the box `row` is visible: its own, or for a text box, that of the box it is in.
fn style_deciding_visibility<'a>(
    rows: &'a PaintSource<'_>,
    row: NodeSlotId,
    kind: NodeKind,
) -> Option<ComputedValuesView<'a>> {
    let styled = if kind_is_text(kind) {
        rows.node_parent_if_live(row)?
    } else {
        row
    };
    rows.node_style_if_live(styled)
}

/// Whether the box `row` and all of its ancestors have a used opacity greater than zero.
fn ancestors_have_opacity(rows: &PaintSource<'_>, row: NodeSlotId) -> bool {
    let mut ancestor = Some(row);
    while let Some(box_) = ancestor {
        let is_text = rows.node_kind_if_live(box_).is_some_and(kind_is_text);
        if !is_text
            && rows
                .node_style_if_live(box_)
                .is_some_and(|style| style.effects().opacity <= 0.0)
        {
            return false;
        }
        ancestor = rows.node_parent_if_live(box_);
    }
    true
}

/// The client rect of the box `row`, which for a text box is the union of the rects of its fragments.
fn client_rect(
    rows: &PaintSource<'_>,
    row: NodeSlotId,
    mapping: &crate::painting::viewport_mapping::ViewportMapping<'_>,
) -> CssPixelRect {
    if !rows.node_kind_if_live(row).is_some_and(kind_is_text) {
        return crate::painting::client_rects::bounding_client_rect(rows, row, mapping);
    }
    let mut united_rect = CssPixelRect::default();
    super::script_entries::text_range_rects(
        rows,
        row,
        super::script_entries::TextRange {
            selection_state: crate::painting::paintable_data::SELECTION_STATE_FULL,
            range_start_offset: 0,
            range_end_offset: 0,
            filter_dom_start: 0,
            filter_dom_end: usize::MAX,
        },
        mapping,
        |rect| united_rect.unite(rect),
    );
    united_rect
}

/// A box that is paintable once its paintable bounding rect intersects with the scrolling area of the document, and
/// what it paints.
struct Candidate {
    row: NodeSlotId,
    paints_non_default_content: bool,
    contentful: Contentful,
}

/// Whether the text of the text box `row` is non-empty: the data of its text node, or the text generated content
/// renders.
fn text_is_non_empty(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    document: NodeRef,
    row: NodeSlotId,
) -> bool {
    let rows = host.fresh_rows(read);
    let text = rows
        .node(row)
        .is_some_and(|node| node.kind == NodeKind::TextNode)
        .then(|| dom_node_of_row(main_thread, document, &rows, row))
        .flatten()
        .filter(|node| matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE));
    if let Some(text) = text {
        let read = text.read(main_thread);
        let units = read.data().units();
        return is_non_empty((0..units.len()).map(|index| units.code_unit_at(index)));
    }
    // NB: Generated text has no DOM node, so its rendered text is looked at instead.
    is_non_empty(super::script_entries::rendered_text_of_text_row(host, row))
}

/// Answers what the rows could not of whether the box of a candidate is contentful, from the DOM node it stands for.
fn resolve_contentful(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    document: NodeRef,
    candidate: &Candidate,
) -> bool {
    let element = |main_thread: &mut MainThread<'_>| {
        let rows = host.fresh_rows(read);
        dom_node_of_row(main_thread, document, &rows, candidate.row)
            .filter(|node| node.node_type() == NodeType::ELEMENT_NODE)
    };
    match candidate.contentful {
        Contentful::No => false,
        Contentful::Yes => true,
        Contentful::Text => text_is_non_empty(main_thread, host, read, document, candidate.row),
        Contentful::InputValue => element(main_thread)
            .filter(|input| input.class_id() == NodeClassId::HTMLInputElement)
            .is_some_and(|input| {
                let value = crate::html::input_state::value(main_thread, input);
                is_non_empty(value.to_utf16().iter().copied())
            }),
        Contentful::ShownImage => {
            if let Some(image_data) = host
                .host_tables()
                .with_owned_image(candidate.row, |image| image.image_data())
            {
                return image_data.is_some();
            }
            element(main_thread)
                .and_then(crate::html::image_provider::shown_image_data)
                .is_some_and(|(image_data, _)| image_data.is_some())
        }
    }
}

/// What decides whether the boxes of a document are paintable, as of one read of its rows.
struct PaintableCheck<'a> {
    host: &'a DocumentHost,
    read: &'a BegunRead,
    scrolling_area: CssPixelRect,
    scroll_offset: CssPixelPoint,
    device_pixels_per_css_pixel: f32,
    mapping: Option<crate::painting::viewport_mapping::ResolvedViewportMapping>,
}

impl PaintableCheck<'_> {
    /// The client rect of the box `row` where its paintable bounding rect intersects with the scrolling area of the
    /// document, which with the box's visibility and opacity makes it paintable.
    /// https://w3c.github.io/paint-timing/#paintable-bounding-rect
    fn client_rect_if_in_scrolling_area(
        &mut self,
        main_thread: &MainThread<'_>,
        row: NodeSlotId,
    ) -> Option<CssPixelRect> {
        // OPTIMIZATION: Preparing the mapping brings the paint properties up to date, which a frame whose boxes all drop
        //               out before their rects are read does not need, so it is prepared at first use. A frame that
        //               paints prepares them anyway, and the preparation done here stays current for it.
        let mapping = self.mapping.get_or_insert_with(|| {
            resolved_viewport_mapping(main_thread, self.host, self.read, self.device_pixels_per_css_pixel)
        });
        self.host.read_rows(self.read, false, |rows| {
            // 1. Let boundingRect be the result of running the getBoundingClientRect() on target.
            let client_rect = client_rect(rows, row, &mapping.mapping());
            let bounding_rect = client_rect.translated(self.scroll_offset.x, self.scroll_offset.y);
            // 2. Clip boundingRect with the document's scrolling area.
            // 3. Return boundingRect.
            // NB: The clipped rect is not empty only if the rect intersects with the scrolling area.
            bounding_rect.intersects(self.scrolling_area).then_some(client_rect)
        })
    }
}

/// Answers for each of `rows` whether its box is paintable, and where `painted_content` does not have both already,
/// whether the document has a box that is paintable and contentful, or one that paints anything other than the default
/// background. Boxes are looked at in tree order, so elements that are not being rendered are skipped, and a box with
/// an opacity of zero hides its whole subtree. The viewport is scrolled to `scroll_offset`.
///
/// # Safety
///
/// `host` must be the live host of the document `document`, on its thread, and none of `rows` may be paintable yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_paint_timing_rows(
    host: &DocumentHost,
    read: &BegunRead,
    document: &NodeCell,
    scroll_offset: FfiCssPixelPoint,
    device_pixels_per_css_pixel: f32,
    rows: ak::SpanMut<'_, FfiPaintTimingRow>,
    painted_content: &mut FfiPaintedContent,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe {
        let main_thread = main_thread(host);
        let document = NodeRef::from_cell(document, &main_thread);
        (main_thread, document)
    };
    let rows_asked = rows.into_slice();
    let snapshot = host.fresh_rows(read);
    let viewport = snapshot
        .bound_viewport_row()
        .filter(|&viewport| snapshot.paintable.paintable_row_is_populated(viewport));
    // OPTIMIZATION: This runs every frame until first contentful paint is reported, which a document with nothing that
    //               can be contentful never does, so its boxes are not walked.
    let finds_painted_content = !painted_content.has_contentful_content
        && (!painted_content.has_non_default_content
            || !host.host_tables().image_observer_sets.borrow().is_empty()
            || snapshot.any_row_may_be_contentful());
    let found = viewport.and_then(|viewport| {
        host.read_rows(read, true, |rows| {
            let scrolling_area = crate::painting::paintable_geometry::scrollable_overflow_rect(rows, viewport)?;
            let is_visible = |row: NodeSlotId, kind: NodeKind| {
                style_deciding_visibility(rows, row, kind)
                    .is_some_and(|style| style.visibility() == visibility::VISIBLE)
            };
            let mut candidates = Vec::new();
            if finds_painted_content {
                rows.for_each_node_in_layout_subtree_in_pre_order_with_pruning(viewport, |row| {
                    let Some(kind) = rows.node_kind_if_live(row) else {
                        return false;
                    };
                    let style = rows.node_style_if_live(row).filter(|_| !kind_is_text(kind));
                    if style.is_some_and(|style| style.effects().opacity <= 0.0) {
                        return false;
                    }
                    let contentful = contentful(rows, row, kind, style);
                    let paints_non_default_content = style.is_some_and(|style| paints_non_default_content(kind, style));
                    if (contentful != Contentful::No || paints_non_default_content) && is_visible(row, kind) {
                        candidates.push(Candidate {
                            row,
                            paints_non_default_content,
                            contentful,
                        });
                    }
                    // NB: The rendered descendants of an svg element make the svg element contentful, so they are not
                    //     looked at by themselves.
                    kind != NodeKind::SVGSVGBox
                });
            }
            // - el's used visibility is visible.
            // - el and all of its ancestors' used opacity is greater than zero.
            for asked in rows_asked.iter_mut() {
                if rows
                    .node_kind_if_live(asked.row)
                    .is_some_and(|kind| is_visible(asked.row, kind) && ancestors_have_opacity(rows, asked.row))
                {
                    asked.state = FfiPaintTimingRowState::Paintable;
                    if text_is_invisible(rows, &snapshot, asked.element_style_node) {
                        asked.element_style_node = 0;
                    }
                }
            }
            Some((scrolling_area, candidates))
        })
    });
    if let Some((scrolling_area, candidates)) = found {
        let mut check = PaintableCheck {
            host,
            read,
            scrolling_area,
            scroll_offset: scroll_offset.into(),
            device_pixels_per_css_pixel,
            mapping: None,
        };
        // - el's paintable bounding rect intersects with the scrolling area of the document.
        for asked in rows_asked
            .iter_mut()
            .filter(|asked| asked.state == FfiPaintTimingRowState::Paintable)
        {
            match check.client_rect_if_in_scrolling_area(&main_thread, asked.row) {
                Some(client_rect) if asked.element_style_node != 0 => asked.client_rect = client_rect.into(),
                Some(_) => {}
                None => asked.state = FfiPaintTimingRowState::NotPaintable,
            }
        }
        for candidate in candidates {
            if painted_content.has_non_default_content && candidate.contentful == Contentful::No {
                continue;
            }
            let is_contentful = resolve_contentful(&mut main_thread, host, read, document, &candidate);
            if (!is_contentful && (painted_content.has_non_default_content || !candidate.paints_non_default_content))
                || check
                    .client_rect_if_in_scrolling_area(&main_thread, candidate.row)
                    .is_none()
            {
                continue;
            }
            painted_content.has_non_default_content = true;
            if is_contentful {
                painted_content.has_contentful_content = true;
                break;
            }
        }
    }
    // OPTIMIZATION: Text that is all white space and paints nothing, often in a box without fragments, is not looked at
    //               again until its data changes to something else.
    for asked in rows_asked.iter_mut() {
        if asked.state == FfiPaintTimingRowState::NotPaintable
            && snapshot.node(asked.row).is_some_and(|node| kind_is_text(node.kind))
            && !text_is_non_empty(&mut main_thread, host, read, document, asked.row)
        {
            asked.state = FfiPaintTimingRowState::NotPaintableEmptyText;
        }
    }
}
