/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cursor that the mouse shows over a box, https://drafts.csswg.org/css-ui/#cursor

use core::ffi::c_void;

use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{FloatRect, IntPoint, IntSize};

use crate::css::computed_color::for_style;
use crate::css::computed_value_types::ComputedCursor;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{image_rendering, user_select};
use crate::css::css_pixels::{CssPixelSize, CssPixels};
use crate::css::style::sheet_input::host_if_made;
use crate::css::style::style_computer::preferred_color_scheme;
use crate::css::style_value::RetainedStyleValueData;
use crate::css::style_value::StyleValueData;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::bindings::{OnMainThread, may_run_script_and_node};
use crate::dom::cssom_view::{forced_read, layout_node, page_scales};
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::containing_shadow_root;
use crate::dom::user_select::box_user_select_used_value;
use crate::html::decoded_image::{DecodedImageDataRef, DecodedImageKind, WeakDecodedImageData};
use crate::html::input_state::{self, INPUT_FACT_HAS_SELECTABLE_TEXT};
use crate::html::media_presentation::web_dom_node_compositor_connection;
use crate::layout::node_data::NodeSlotId;
use crate::layout::style_images::{StyleCursorImageContent, style_cursor_image};
use crate::painting::ffi::resizer_cursor;
use crate::painting::paint_read::PaintRead as _;
use crate::painting::rasterize::{RasterImage, rasterize_image};
use crate::painting::record::paint::background::to_gfx_scaling_mode;
use crate::painting::record::paint::gradient_resolution::resolve_gradient_paint_with_input;
use crate::painting::record::vector_images::render_vector_image;
use crate::render_state::{DocumentHost, resolve_predefined_cursor, standard_cursor_for_css_cursor};
use crate::stage::MayRunScript;

pub use crate::render_state::{FfiPageCursor, StandardCursor};

/// What the mouse is over.
pub struct CursorTarget<'a> {
    /// The box that was hit.
    pub slot: NodeSlotId,
    /// The box whose resize handle was hit, if one was.
    pub resize_handle: Option<NodeSlotId>,
    pub is_text_fragment: bool,
    /// The node that the events of the mouse are dispatched to, and the box that their coordinates are relative to.
    pub node: &'a NodeCell,
    pub node_slot: NodeSlotId,
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Asks the client of the page of `document` to show the Gfx::DecodedImageFrame as the cursor, unless it shows that.
    /// Answers the number of the request, or 0 where it was to replace an earlier one, and there was a later one since.
    fn web_page_show_image_cursor(
        document: &NodeCell,
        frame: *const c_void,
        hotspot_x: i32,
        hotspot_y: i32,
        replaces: Option<&u64>,
    ) -> u64;
    /// As above, for a predefined cursor.
    fn web_page_show_standard_cursor(document: &NodeCell, cursor: StandardCursor, replaces: Option<&u64>) -> u64;
    /// The number of the last request for a cursor of the page of `document`, whoever made it.
    fn web_page_last_cursor_request(document: &NodeCell) -> u64;
}

/// How many painted cursor images a document keeps, for a pointer that moves between boxes with different ones.
const MAXIMUM_PAINTED_CURSORS: usize = 4;

/// What the image of a cursor value was painted from, which an image-set() can switch.
enum PaintedSource {
    Image(WeakDecodedImageData),
    /// A gradient that the cursor value holds.
    Gradient(*const StyleValueData),
}

impl PaintedSource {
    fn of(content: &StyleCursorImageContent<'_>) -> Self {
        match *content {
            StyleCursorImageContent::ImageData(image_data) => Self::Image(WeakDecodedImageData::new(image_data)),
            StyleCursorImageContent::Gradient(gradient) => Self::Gradient(gradient),
        }
    }

    fn is(&self, content: &StyleCursorImageContent<'_>) -> bool {
        match (self, content) {
            (Self::Image(painted), StyleCursorImageContent::ImageData(image_data)) => {
                painted.get().is_some_and(|painted| painted == *image_data)
            }
            (Self::Gradient(painted), StyleCursorImageContent::Gradient(gradient)) => {
                core::ptr::eq(*painted, *gradient)
            }
            _ => false,
        }
    }
}

/// The image of a cursor value as it was painted.
pub(crate) struct PaintedCursor {
    // NB: This keeps the value alive, so another value cannot have the same address.
    value: RetainedStyleValueData,
    source: PaintedSource,
    /// The color, and its value without the rounding, which relative colors in a gradient start from.
    current_color: (u32, RetainedStyleValueData),
    color_scheme: u8,
    device_pixels_per_css_pixel: f64,
    frame: ImageFrameHandle,
}

/// A cursor shown from a list with images, which a change to the color or the color scheme it is painted with, or the end
/// of an image's load, can change while the mouse rests.
pub(crate) struct ShownImageCursor {
    cursors: Vec<ComputedCursor>,
    owner: NodeSlotId,
    painted_for: NodeSlotId,
    /// None where the predefined cursor that ends the list is shown.
    frame: Option<ImageFrameHandle>,
    /// The number of the request that showed it. Once there is a later one, something else decides the cursor.
    request: u64,
}

/// Paints the image of `cursor`, the item `index` of the cursor list of the style of the box in `owner`, or
/// of an element without one where it is the invalid slot. The image is painted for the box in `painted_for`, or for the
/// parent of the owner where that is the invalid slot. Answers the image and its hotspot, if there is one to
/// show.
fn paint_image_cursor(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    host: &DocumentHost,
    cursor: &ComputedCursor,
    index: u32,
    owner: NodeSlotId,
    painted_for: NodeSlotId,
) -> Option<(ImageFrameHandle, IntPoint)> {
    let value = cursor.cursor.optional_data().expect("a cursor value is there");
    let image = style_cursor_image(host, owner, index, value)?;
    let size = image.size;
    if size.width <= 0 || size.height <= 0 {
        return None;
    }
    let painted_for = if painted_for == NodeSlotId::INVALID {
        host.row_identities(forced_read()).parent(owner)
    } else {
        Some(painted_for)
    };
    // A cursor image is not embedded by any element, so it follows the page's own preference.
    let color_scheme = preferred_color_scheme(document);
    let device_pixels_per_css_pixel = page_scales(document).device_pixels_per_css_pixel;

    let painted_cursors = &host.host_tables().painted_cursors;
    let (current_color, kept_frame, gradient) = host.read_rows(forced_read(), false, |rows| {
        let style = rows.node_style_if_live(painted_for?)?;
        let text = style.inherited_text();
        let current_color = (text.color, text.color_style_value.clone());
        let kept_frame = painted_cursors
            .borrow()
            .iter()
            .find(|painted| {
                painted.value.pointer() == cursor.cursor.pointer()
                    && painted.source.is(&image.content)
                    && painted.current_color == current_color
                    && painted.color_scheme == color_scheme
                    && painted.device_pixels_per_css_pixel == device_pixels_per_css_pixel
                    && painted.frame.size() == size
            })
            .map(|painted| painted.frame.clone());
        let gradient = match image.content {
            StyleCursorImageContent::Gradient(gradient) if kept_frame.is_none() => {
                let tile_size = CssPixelSize::new(
                    CssPixels::from_integer(size.width.into()),
                    CssPixels::from_integer(size.height.into()),
                );
                Some(resolve_gradient_paint_with_input(
                    gradient,
                    tile_size,
                    &for_style(style),
                ))
            }
            _ => None,
        };
        Some((current_color, kept_frame, gradient))
    })?;

    let frame = kept_frame.or_else(|| {
        let raster_image = match (image.content, gradient) {
            (_, Some(gradient)) => RasterImage::Gradient {
                gradient,
                device_pixels_per_css_pixel,
            },
            (StyleCursorImageContent::ImageData(image_data), None) => {
                raster_image_of(main_thread, image_data, size, color_scheme)?
            }
            (StyleCursorImageContent::Gradient(_), None) => return None,
        };
        // SAFETY: The document is live, and its page keeps the connection while this runs on the main thread.
        let connection = unsafe { web_dom_node_compositor_connection(document).as_ref() }?;
        let frame = rasterize_image(connection, raster_image, size)?;
        let mut painted_cursors = painted_cursors.borrow_mut();
        if painted_cursors.len() == MAXIMUM_PAINTED_CURSORS {
            painted_cursors.remove(0);
        }
        painted_cursors.push(PaintedCursor {
            value: cursor.cursor.clone(),
            source: PaintedSource::of(&image.content),
            current_color,
            color_scheme,
            device_pixels_per_css_pixel,
            frame: frame.clone(),
        });
        Some(frame)
    })?;
    Some((frame, image.hotspot))
}

/// How to rasterize the image data at `size`.
fn raster_image_of(
    main_thread: &mut MayRunScript<'_>,
    image_data: DecodedImageDataRef,
    size: IntSize,
    color_scheme: u8,
) -> Option<RasterImage> {
    let facts = image_data.facts();
    if facts.kind != DecodedImageKind::Vector {
        return Some(RasterImage::Frame {
            // NB: No recording reports the draw, so the image is drawn at its full size.
            frame: image_data.full_size_frame()?,
            scaling_mode: to_gfx_scaling_mode(
                image_rendering::AUTO,
                (facts.natural_width, facts.natural_height),
                (size.width, size.height),
            ),
        });
    }
    let (records, size) = render_vector_image(
        main_thread,
        image_data,
        FloatRect::new(0.0, 0.0, size.width as f32, size.height as f32),
        color_scheme,
    )?;
    Some(RasterImage::Vector { records, size })
}

/// The cursor that the first value of a list of them that can be shown asks for.
enum CursorList {
    Standard(StandardCursor),
    /// The values up to a predefined one, of which any but the last are images.
    WithImages(Vec<ComputedCursor>),
}

fn cursor_list(style: ComputedValuesView<'_>, shows_text: bool) -> CursorList {
    let cursors = style.inherited_ui().cursor.as_slice();
    match cursors.first() {
        Some(cursor) if cursor.is_cursor_value => CursorList::WithImages(
            cursors
                .iter()
                .map(|cursor| ComputedCursor {
                    predefined: resolve_predefined_cursor(cursor.predefined, shows_text, style.writing_mode()),
                    ..cursor.clone()
                })
                .collect(),
        ),
        Some(cursor) => CursorList::Standard(standard_cursor_for_css_cursor(resolve_predefined_cursor(
            cursor.predefined,
            shows_text,
            style.writing_mode(),
        ))),
        // We should never get here
        None => CursorList::Standard(StandardCursor::None),
    }
}

/// The predefined cursor of the list, or none where the client was asked to show one of a list with images.
fn show_cursor(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    host: &DocumentHost,
    list: CursorList,
    owner: NodeSlotId,
    painted_for: NodeSlotId,
) -> Option<StandardCursor> {
    let cursors = match list {
        CursorList::Standard(cursor) => return Some(cursor),
        CursorList::WithImages(cursors) => cursors,
    };
    show_cursor_of_list_with_images(main_thread, document, host, cursors, owner, painted_for, None);
    None
}

/// Shows the first of `cursors` that can be shown, unless that is what `shown` says is shown already.
fn show_cursor_of_list_with_images(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    host: &DocumentHost,
    cursors: Vec<ComputedCursor>,
    owner: NodeSlotId,
    painted_for: NodeSlotId,
    shown: Option<ShownImageCursor>,
) {
    // We should never get to the end of the list without a cursor to show
    let mut predefined = StandardCursor::None;
    let mut image = None;
    for (cursor, index) in cursors.iter().zip(0..) {
        if !cursor.is_cursor_value {
            predefined = standard_cursor_for_css_cursor(cursor.predefined);
            break;
        }
        image = paint_image_cursor(main_thread, document, host, cursor, index, owner, painted_for);
        if image.is_some() {
            break;
        }
    }
    let frame_pointer = |frame: Option<&ImageFrameHandle>| frame.map(ImageFrameHandle::as_raw);
    let replaces = shown.as_ref().map(|shown| &shown.request);
    let request = match (&shown, &image) {
        (Some(shown), image)
            if frame_pointer(shown.frame.as_ref()) == frame_pointer(image.as_ref().map(|(frame, _)| frame)) =>
        {
            shown.request
        }
        // SAFETY: The document and the frame are live.
        (_, Some((frame, hotspot))) => unsafe {
            web_page_show_image_cursor(document.cell(), frame.as_raw(), hotspot.x, hotspot.y, replaces)
        },
        // SAFETY: The document is live.
        (_, None) => unsafe { web_page_show_standard_cursor(document.cell(), predefined, replaces) },
    };
    if request == 0 {
        return;
    }
    *host.host_tables().shown_image_cursor.borrow_mut() = Some(ShownImageCursor {
        cursors,
        owner,
        painted_for,
        frame: image.map(|(frame, _)| frame),
        request,
    });
}

/// Whether the cursor that the page shows comes from a list with images of the style of a box in `document`.
pub(super) fn shows_image_cursor(document: NodeRef) -> bool {
    host_if_made(document).is_some_and(|host| {
        host.host_tables()
            .shown_image_cursor
            .borrow()
            .as_ref()
            // SAFETY: The document is live.
            .is_some_and(|shown| shown.request == unsafe { web_page_last_cursor_request(document.cell()) })
    })
}

/// Shows the cursor of `document` that comes from a list with images again, where what it is painted with changed.
pub(super) fn refresh_image_cursor(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let Some(host) = host_if_made(document) else {
        return;
    };
    let Some(mut shown) = host.host_tables().shown_image_cursor.take() else {
        return;
    };
    // SAFETY: The document is live.
    if shown.request != unsafe { web_page_last_cursor_request(document.cell()) } {
        return;
    }
    let boxes_are_live = host.read_rows(forced_read(), false, |rows| {
        [shown.owner, shown.painted_for]
            .into_iter()
            .all(|slot| slot == NodeSlotId::INVALID || rows.node_style_if_live(slot).is_some())
    });
    if boxes_are_live {
        let cursors = core::mem::take(&mut shown.cursors);
        let (owner, painted_for) = (shown.owner, shown.painted_for);
        show_cursor_of_list_with_images(main_thread, document, host, cursors, owner, painted_for, Some(shown));
    }
}

/// Leaves the cursor to the content that the mouse went into, which another process may host.
pub fn forget_shown_image_cursor(cx: impl OnMainThread, document: &NodeCell) {
    let (_, document) = main_thread_and_node(cx, document);
    if let Some(host) = host_if_made(document) {
        host.host_tables().shown_image_cursor.take();
    }
}

// https://drafts.csswg.org/css-ui/#valdef-cursor-auto
// The UA determines the cursor to display based on the current context: auto behaves as text over selectable text or
// editable elements, and default otherwise.
// NB: All of a text control is the text that can be edited, including any part of it its value doesn't reach, and the
//     parts of its shadow tree.
fn is_over_text_control(node: NodeRef) -> bool {
    let control = containing_shadow_root(node)
        .filter(|root| root.is_user_agent_internal_shadow_root())
        .and_then(|root| root.host())
        .unwrap_or(node);
    match control.class_id() {
        NodeClassId::HTMLInputElement => {
            input_state::facts(input_state::type_state(control)) & INPUT_FACT_HAS_SELECTABLE_TEXT != 0
        }
        class_id => class_id == NodeClassId::HTMLTextAreaElement,
    }
}

/// The predefined cursor to show over `target` in the layout of `document`, or none where the client was asked to show one
/// of a list with images instead.
pub fn cursor_over(cx: impl OnMainThread, document: &NodeCell, target: &CursorTarget<'_>) -> Option<StandardCursor> {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    let Some(host) = host_if_made(document) else {
        return Some(StandardCursor::Arrow);
    };
    if let Some(cursor) = target.resize_handle.and_then(|slot| resizer_cursor(host, slot)) {
        return Some(cursor);
    }

    let (_, node) = main_thread_and_node(cx, target.node);
    let node_box = if node.is_document() {
        host.row_identities(forced_read()).bound_viewport_row()
    } else {
        layout_node(&main_thread, host, node)
    };
    // NB: Text dispatches to its parent element in the flat tree, which has no box of its own when it is
    //     `display: contents`. The cursor over the text then resolves against the box the text is in.
    let node_box = node_box.or(target.is_text_fragment.then_some(target.node_slot));

    let is_selectable_text_fragment = target.is_text_fragment
        && node_box.is_some_and(|slot| {
            let rows = host.fresh_rows(forced_read());
            box_user_select_used_value(&mut main_thread, document, &rows, slot) != user_select::NONE
        });
    let shows_text =
        is_selectable_text_fragment || is_editable_or_editing_host(&main_thread, node) || is_over_text_control(node);
    if shows_text || (node.is_element() && node_box.is_some()) {
        let list = host.read_rows(forced_read(), false, |rows| {
            rows.node_style_if_live(target.slot)
                .map(|style| cursor_list(style, shows_text))
        });
        return match list {
            Some(list) => show_cursor(
                &mut main_thread,
                document,
                host,
                list,
                target.slot,
                node_box.unwrap_or(NodeSlotId::INVALID),
            ),
            None => Some(StandardCursor::Arrow),
        };
    }

    // AD-HOC: Area elements are never rendered, so they have no layout node of their own to resolve a cursor from. Resolve
    //         the cursor from the area's computed values instead, falling back to the layout node of the image that renders
    //         the area's image map for image cursors.
    if node.class_id() == NodeClassId::HTMLAreaElement
        && let Some(list) = node.read(&main_thread).as_element().and_then(|area| {
            area.installed_style()
                .map(|style| cursor_list(style.computed_values(), false))
        })
    {
        return show_cursor(&mut main_thread, document, host, list, NodeSlotId::INVALID, target.slot);
    }
    Some(StandardCursor::Arrow)
}
