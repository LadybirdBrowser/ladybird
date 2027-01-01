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

use super::host_reads::read_arena;
use super::node_data::{NodeKind, NodeSlotId};
use super::node_facts::kind_is_text;
use super::tree_update_marks::MarkedBox;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{line_style, visibility};
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use crate::css::style::fast_hash::FastMap as HashMap;
use crate::css::style_value::{BackgroundSizePayload, StyleValueData};
use crate::dom::bindings::main_thread_and_node;
use crate::dom::box_description::dom_node_of_row;
use crate::dom::cssom_view::{forced_read, host_of, layout_node, page_scales, viewport_rect};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::html::image_provider::image_data_shown_by_box;
use crate::html::navigable_container::node_navigable;
use crate::painting::host::FfiLayerImageList;
use crate::painting::layer_image_paint_facts::LayerImagePaintFacts;
use crate::painting::paint_read::{GeometryRead, PaintRead, PaintSource};
use crate::painting::replaced_paint_facts::{ReplacedPaintFacts, VideoPaintFacts};
use crate::painting::style_queries::{comma_items, is_abstract_image};
use crate::painting::viewport_mapping::resolved_viewport_mapping;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::{MainThread, OnMainThread};

/// What a document paints, as the reports of first paint and first contentful paint need to know it.
#[derive(Clone, Copy, Default)]
pub struct PaintedContent {
    pub has_non_default_content: bool,
    pub has_contentful_content: bool,
}

/// Whether a box is paintable, and of a text box that is not, whether its text is all white space, which it stays
/// until its data changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaintTimingRowState {
    NotPaintable,
    Paintable,
    NotPaintableEmptyText,
}

/// A box paint timing asks about, and what it answers. For a text box, it names the style node of the element that
/// owns its text node, which is cleared where that element's text paints nothing that largest contentful paint counts,
/// and a paintable text box whose style node is kept gets its client rect.
#[derive(Clone, Copy)]
struct PaintTimingRow {
    row: NodeSlotId,
    state: PaintTimingRowState,
    element_style_node: u32,
    client_rect: CssPixelRect,
}

impl PaintTimingRow {
    fn new(row: NodeSlotId, element_style_node: u32) -> Self {
        Self {
            row,
            state: PaintTimingRowState::NotPaintable,
            element_style_node,
            client_rect: CssPixelRect::default(),
        }
    }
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
    let Some(background_size) = style.background().background_size.optional_data() else {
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
    let background_image_count = style
        .background()
        .background_image
        .optional_data()
        .map_or(0, |images| comma_items(images).len());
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
    if style
        .background()
        .background_image
        .optional_data()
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
    let mut ancestor = row;
    while let Some(node) = rows.node(ancestor) {
        if !kind_is_text(node.kind) && node.style().is_some_and(|style| style.effects().opacity <= 0.0) {
            return false;
        }
        ancestor = node.parent;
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
    match candidate.contentful {
        Contentful::No => false,
        Contentful::Yes => true,
        Contentful::Text => text_is_non_empty(main_thread, host, read, document, candidate.row),
        Contentful::InputValue => dom_node_of_row(main_thread, document, &host.fresh_rows(read), candidate.row)
            .filter(|input| input.class_id() == NodeClassId::HTMLInputElement)
            .is_some_and(|input| {
                let value = crate::html::input_state::value(main_thread, input);
                is_non_empty(value.to_utf16().iter().copied())
            }),
        Contentful::ShownImage => image_data_shown_by_box(main_thread, document, host, read, candidate.row).is_some(),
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

/// Answers for each of `rows_asked` whether its box is paintable, and where `painted_content` does not have both
/// already, whether the document has a box that is paintable and contentful, or one that paints anything other than the
/// default background. Boxes are looked at in tree order, so elements that are not being rendered are skipped, and a box
/// with an opacity of zero hides its whole subtree. The viewport is scrolled to `scroll_offset`. None of the rows asked
/// about may be paintable yet.
#[expect(clippy::too_many_arguments)]
fn answer_paint_timing_rows(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    document: NodeRef,
    scroll_offset: CssPixelPoint,
    device_pixels_per_css_pixel: f32,
    rows_asked: &mut [PaintTimingRow],
    painted_content: &mut PaintedContent,
) {
    let snapshot = host.fresh_rows(read);
    let viewport = snapshot
        .bound_viewport_row()
        .filter(|&viewport| snapshot.paintable.paintable_row_is_populated(viewport));
    // OPTIMIZATION: This runs every frame until first contentful paint is reported, which a document with nothing that
    //               can be contentful never does, so its boxes are not walked.
    let finds_painted_content = !painted_content.has_contentful_content
        && (!painted_content.has_non_default_content
            || !host.host_tables().style_images.borrow().is_empty()
            || snapshot.any_row_may_be_contentful());
    let found = viewport.and_then(|viewport| {
        host.read_rows(read, true, |rows| {
            let scrolling_area = crate::painting::paintable_geometry::page_scrollable_overflow_rect(rows, viewport)?;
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
                    asked.state = PaintTimingRowState::Paintable;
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
            scrolling_area: scrolling_area.on_page(),
            scroll_offset,
            device_pixels_per_css_pixel,
            mapping: None,
        };
        // - el's paintable bounding rect intersects with the scrolling area of the document.
        for asked in rows_asked
            .iter_mut()
            .filter(|asked| asked.state == PaintTimingRowState::Paintable)
        {
            match check.client_rect_if_in_scrolling_area(main_thread, asked.row) {
                Some(client_rect) if asked.element_style_node != 0 => asked.client_rect = client_rect,
                Some(_) => {}
                None => asked.state = PaintTimingRowState::NotPaintable,
            }
        }
        for candidate in candidates {
            if painted_content.has_non_default_content && candidate.contentful == Contentful::No {
                continue;
            }
            let is_contentful = resolve_contentful(main_thread, host, read, document, &candidate);
            if (!is_contentful && (painted_content.has_non_default_content || !candidate.paints_non_default_content))
                || check
                    .client_rect_if_in_scrolling_area(main_thread, candidate.row)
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
        if asked.state == PaintTimingRowState::NotPaintable
            && snapshot.node(asked.row).is_some_and(|node| kind_is_text(node.kind))
            && !text_is_non_empty(main_thread, host, read, document, asked.row)
        {
            asked.state = PaintTimingRowState::NotPaintableEmptyText;
        }
    }
}

/// What paint timing finds painted as a rendering update of a document ends.
pub struct PaintedFrame {
    /// Whether the box of each image asked about is paintable.
    pub paintable_images: Vec<bool>,
    /// The elements that got their first owned text nodes, with the union of the client rects of those text nodes, in
    /// the order they got them.
    pub painted_text_nodes: Vec<(NodeRef, CssPixelRect)>,
    /// What the document paints, as far as the reports of first paint and first contentful paint still ask.
    pub painted_content: PaintedContent,
}

/// Forgets the text rows of `document` that were not paintable yet, and has its layout stop noting the text rows that
/// get new rendered text, as nothing reports a text node that is painted from now on.
pub fn stop_noting_text_for_first_paint(cx: impl OnMainThread, document: &NodeCell) {
    let (main_thread, document) = main_thread_and_node(cx, document);
    let Some(host) = host_of(&main_thread, document) else {
        return;
    };
    let tables = host.host_tables();
    tables.text_rows_pending_first_paint.borrow_mut().clear();
    if !tables.stopped_noting_text_rows_for_first_paint.replace(true) {
        read_arena(host, host.begun_read_of_script_call(forced_read()), (), |arena, ()| {
            arena.stop_noting_text_rows_for_first_paint();
        });
    }
}

/// Whether `document` has text rows that were not paintable yet, and whether its layout may have noted a text row that
/// was given new rendered text since the last frame, which it knows without asking the render state.
pub fn text_may_await_first_paint(cx: impl OnMainThread, document: &NodeCell) -> (bool, bool) {
    let (main_thread, document) = main_thread_and_node(cx, document);
    host_of(&main_thread, document).map_or((false, false), |host| {
        (
            !host.host_tables().text_rows_pending_first_paint.borrow().is_empty(),
            host.text_rows_may_await_first_paint(),
        )
    })
}

/// The element whose box is the containing block of the text box `text_row`. The viewport's row names no element.
fn element_which_determines_the_containing_block_of(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    rows: &super::row_reads::RowSnapshot,
    paint: &PaintSource<'_>,
    text_row: NodeSlotId,
) -> Option<NodeRef> {
    let mut box_ = paint.node_containing_block_if_live(text_row);
    while let Some(row) = box_.filter(|row| !row.is_invalid()) {
        if let Some(element) = dom_node_of_row(main_thread, document, rows, row).filter(|node| node.is_element()) {
            return Some(element);
        }
        if rows.generated_for(row) != 0
            && let Some(style_node) = rows.style_node(row)
            && let Some(generator) = crate::css::style::style_nodes::node_for_style_node(document, style_node.raw())
            && generator.is_element()
        {
            return Some(generator);
        }
        box_ = Some(rows.parent_slot(row));
    }
    None
}

/// Which box of an element shows an image. The default is its own box, as the image of the element or as a background.
#[derive(Clone, Copy, Default)]
pub struct BoxShowingImage {
    /// The kind of pseudo-element of the element that the box is of, or 0 for the element itself.
    pub generated_for: u8,
    /// The row of the image, where that is generated content. Next to other content, it has a box of its own in that of
    /// the pseudo-element.
    pub(crate) generated_image_row: Option<NodeSlotId>,
}

/// An element that shows an image, and which of its boxes does.
#[derive(Clone, Copy)]
pub struct ImageElement<'a> {
    pub element: &'a NodeCell,
    pub shown_by: BoxShowingImage,
}

/// The row of the box that shows the image of `element`, or of its kind of pseudo-element `generated_for`.
fn image_row(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    element: NodeRef,
    generated_for: u8,
) -> Option<NodeSlotId> {
    if generated_for == 0 {
        return layout_node(main_thread, host, element);
    }
    let style_node = element.style_node_id()?;
    host.row_identities(forced_read())
        .bound_pseudo_element_row(style_node, generated_for)
}

/// Answers which of `images` and of the text nodes of `document` that were not painted yet have paintable boxes, and,
/// where `painted_content` does not have both already, what the document paints. `takes_noted_text` says whether its
/// layout may have noted text rows since the last frame.
pub fn paint_timing_frame(
    cx: impl OnMainThread,
    document: &NodeCell,
    images: &[ImageElement<'_>],
    takes_noted_text: bool,
    painted_content: PaintedContent,
) -> PaintedFrame {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    let mut frame = PaintedFrame {
        paintable_images: vec![false; images.len()],
        painted_text_nodes: Vec::new(),
        painted_content,
    };
    // NB: The host outlives the call, which reads it with a token of its own while the main thread token is lent out.
    let host_reader = MainThread::of(cx);
    let Some(host) = host_of(&host_reader, document) else {
        return frame;
    };
    let read = host.begun_read_of_script_call(forced_read());
    let mut rows = Vec::new();

    // NB: The request is available, as the record was made once it was. The image is ready to be painted once its
    //     element is paintable.
    let image_rows: Vec<Option<usize>> = images
        .iter()
        .map(|image| {
            let element = crate::dom::bindings::node(cx, image.element);
            let generated_for = image.shown_by.generated_for;
            let row = image_row(&main_thread, host, element, generated_for)?;
            // NB: An image that loaded beside the frame is not in its layout, where its box can be empty. A later frame
            //     paints it.
            let element_box = match element.style_node_id() {
                Some(generator) if generated_for != 0 => MarkedBox::PseudoElement {
                    generator,
                    generated_for,
                },
                style_node => MarkedBox::Node(style_node),
            };
            if host.sets_aside_layout_of(image.shown_by.generated_image_row.unwrap_or(row), element_box) {
                return None;
            }
            rows.push(PaintTimingRow::new(row, 0));
            Some(rows.len() - 1)
        })
        .collect();

    // NB: The text rows the layout noted since the last frame join the ones that were not paintable yet. The layout hands
    //     each one out once, so a row is in the list twice only if it was pending already.
    let mut text_rows = core::mem::take(&mut *host.host_tables().text_rows_pending_first_paint.borrow_mut());
    if takes_noted_text {
        let pending_count = text_rows.len();
        text_rows.extend(read_arena(host, read, (), |arena, ()| {
            arena.take_text_rows_for_first_paint()
        }));
        if pending_count != 0 && text_rows.len() != pending_count {
            text_rows.sort_unstable_by_key(|row| row.index);
            text_rows.dedup_by_key(|row| row.index);
        }
    }

    let mut text_row_elements = Vec::new();
    // Finding which elements own the pending text runs no script and changes no layout rows.
    host.read_rows_with_snapshot(read, |snapshot, paint| {
        text_rows.retain(|&row| {
            // NB: A text node whose layout node is gone has its new layout node noted once it gets one.
            if snapshot.row_facts(row).is_none() {
                return false;
            }
            // NB: Generated text has no DOM node. It belongs to the element whose box contains it, like any other text.
            let text = dom_node_of_row(&main_thread, document, snapshot, row)
                .filter(|node| matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE));
            if text.is_some_and(|text| !text.is_connected() || text.document() != document) {
                return false;
            }

            // OPTIMIZATION: Once an element is in the set of elements with rendered text, the text nodes it owns are never
            //               read, so a text node whose element is in it already is not looked at again. Its layout node is
            //               noted again if its text changes, or if it is rebuilt, as it is when the node moves.
            let Some(element) =
                element_which_determines_the_containing_block_of(&mut main_thread, document, snapshot, paint, row)
            else {
                return false;
            };
            if element.is_in_set_of_elements_with_rendered_text() {
                return false;
            }
            let style_node = element
                .read(&main_thread)
                .core()
                .style_node_id()
                .map_or(0, |id| id.raw());
            text_row_elements.push(element);
            rows.push(PaintTimingRow::new(row, style_node));
            true
        });
    });

    let viewport = viewport_rect(document);
    let scroll_offset = CssPixelPoint::new(viewport.x, viewport.y);
    answer_paint_timing_rows(
        &mut main_thread,
        host,
        read,
        document,
        scroll_offset,
        page_scales(document).device_pixels_per_css_pixel as f32,
        &mut rows,
        &mut frame.painted_content,
    );

    for (paintable, row) in frame.paintable_images.iter_mut().zip(image_rows) {
        *paintable = row.is_some_and(|row| rows[row].state == PaintTimingRowState::Paintable);
    }

    // NB: This is when the user agent paints a Text node for the first time.
    let first_text_row = rows.len() - text_row_elements.len();
    let mut painted_text_node_indices = HashMap::default();
    let mut text_index = 0;
    text_rows.retain(|_| {
        let asked = rows[first_text_row + text_index];
        let element = text_row_elements[text_index];
        text_index += 1;
        match asked.state {
            PaintTimingRowState::NotPaintable => return true,
            // OPTIMIZATION: Text that is all white space and paints nothing is not looked at again until its data
            //               changes to something else.
            PaintTimingRowState::NotPaintableEmptyText => return false,
            PaintTimingRowState::Paintable => {}
        }

        // https://w3c.github.io/paint-timing/#sec-modifications-dom
        // When the user agent paints a Text node text for the first time, it should execute the following steps:
        // FIXME: - If text will not be painted due to the font face being in its font block period, then return.

        // - Let element be the Element which determines the containing block of text.
        // NB: The element was found above.

        // - Append text to element's set of owned text nodes.
        // NB: The set of owned text nodes is only read for the elements that are appended to paintedTextNodes, in this
        //     frame, by largest contentful paint, which only reads the union of their client rects.
        let index = *painted_text_node_indices
            .entry(core::ptr::from_ref(element.cell()))
            .or_insert_with(|| {
                frame.painted_text_nodes.push((element, CssPixelRect::default()));
                frame.painted_text_nodes.len() - 1
            });
        frame.painted_text_nodes[index].1.unite(asked.client_rect);
        false
    });
    *host.host_tables().text_rows_pending_first_paint.borrow_mut() = text_rows;

    // 6. For each Element element in doc's descendants:
    // OPTIMIZATION: Only the elements that got their first owned text nodes in this frame can be appended below.
    for &(element, _) in &frame.painted_text_nodes {
        // 1. If element is contained in doc's set of elements with rendered text, continue.
        // 2. If element's set of owned text nodes is empty, continue.
        // NB: Both were checked as the text nodes were appended.

        // 3. Append element to doc's set of elements with rendered text.
        element.append_to_set_of_elements_with_rendered_text();

        // 4. Append element to paintedTextNodes.
        // NB: The element is in paintedTextNodes already.
    }
    frame
}

/// The bounding client rect of the box that shows the image of `image`, as of layout that is up to date, and the content
/// box within it, or the bounding client rect where its box was not laid out.
pub fn bounding_client_rect_and_content_box(
    cx: impl OnMainThread,
    image: ImageElement<'_>,
) -> (CssPixelRect, CssPixelRect) {
    let (main_thread, element) = main_thread_and_node(cx, image.element);
    let document = element.document();
    let Some(host) = host_of(&main_thread, element).filter(|_| node_navigable(document).is_some()) else {
        return Default::default();
    };
    let Some(slot) = image_row(&main_thread, host, element, image.shown_by.generated_for) else {
        return Default::default();
    };
    let read = host.begun_read_of_script_call(forced_read());
    let device_pixels_per_css_pixel = page_scales(document).device_pixels_per_css_pixel;
    let mapping = resolved_viewport_mapping(&main_thread, host, read, device_pixels_per_css_pixel as f32);
    host.read_rows(read, false, |rows| {
        let slot = image
            .shown_by
            .generated_image_row
            .filter(|&row| rows.node_kind_if_live(row) == Some(NodeKind::ImageBox))
            .unwrap_or(slot);
        let principal_box = crate::dom::cssom_view::principal_box(rows, slot);
        let border_box = crate::painting::client_rects::bounding_client_rect(rows, principal_box, &mapping.mapping());
        if !rows.paintable_row_is_populated(slot) {
            return (border_box, border_box);
        }
        let (_, padding, border) = crate::painting::paintable_geometry::unbroken_box_model(rows, slot);
        let (left, top) = (border.left + padding.left, border.top + padding.top);
        let (right, bottom) = (border.right + padding.right, border.bottom + padding.bottom);
        let content_box = CssPixelRect::new(
            border_box.x + left,
            border_box.y + top,
            (border_box.width - left - right).max(CssPixels::default()),
            (border_box.height - top - bottom).max(CssPixels::default()),
        );
        (border_box, content_box)
    })
}

/// The size of the viewport of the navigable of `document`, or none where it has no navigable.
pub fn viewport_size(cx: impl OnMainThread, document: &NodeCell) -> Option<(CssPixels, CssPixels)> {
    let (main_thread, document) = main_thread_and_node(cx, document);
    viewport_size_of_document(&main_thread, document)
}

pub(crate) fn viewport_size_of_document(_: &MainThread<'_>, document: NodeRef) -> Option<(CssPixels, CssPixels)> {
    let viewport = viewport_rect(document);
    node_navigable(document).map(|_| (viewport.width, viewport.height))
}

/// The ID of the element `element`, or the empty string where it has none.
/// https://dom.spec.whatwg.org/#concept-id
pub fn element_id(cx: impl OnMainThread, element: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, element);
    crate::dom::element::as_element(&main_thread, element)
        .id()
        .map_or_else(ak::Utf16String::default, |id| id.to_fly_string().into())
}

/// Whether the root of `node` is `root`.
/// https://dom.spec.whatwg.org/#concept-tree-root
pub fn root_is(cx: impl OnMainThread, node: &NodeCell, root: &NodeCell) -> bool {
    crate::dom::bindings::node(cx, node).root() == crate::dom::bindings::node(cx, root)
}
