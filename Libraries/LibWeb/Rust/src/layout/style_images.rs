/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The images that the style of a box asks for: the images of its background, mask and border image layers, of its
//! cursor and of its list marker. The box's row owns them in the host tables, which drop them with the row.
//!
//! The images are the entries of one client set of the document's CSS image resources, see the bindings crate's
//! css::image_resources, list by list in the order of [`StyleImageList`], with an entry for each item of a list whether
//! or not it names an image resource.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::WeakImpl;
use smallvec::{SmallVec, smallvec};

use super::node_data::NodeSlotId;
use crate::css::absolutize::number_from_value;
use crate::css::computed_value_views::{ComputedValuesView, StyleRecordGroups};
use crate::css::css_pixels::{CssPixelSize, CssPixels};
use crate::css::style_value::{StyleValueData, image_set_select_option};
use crate::dom::hooks::{self, ImageRequestStep, ImageStep};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::html::image_provider::{
    content_of_image_data, natural_size_of_image_data_at, single_pixel_color_of_image_data,
};
use crate::layout::replaced_sizing::{SizeWithAspectRatio, run_default_sizing_algorithm};
use crate::layout::tree_update_marks::{FfiBoxMarks, render_state_mark_row_box};
use crate::painting::host::{FfiLayerImageList, FfiNaturalSize};
use crate::painting::image_content::ImageContent;
use crate::painting::layer_image_paint_facts::{LayerImagePaintFacts, LayerImagePaintFactsEntry};
use crate::painting::paint_changes::set_layer_image_paint_facts;
use crate::painting::style_queries::{comma_items, handle_value, is_abstract_image};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!();

/// NB: These match CLIENT_DID_UPDATE and CLIENT_REPORT_TO_PAINT_TIMING in the bindings crate's css::image_resources.
const CLIENT_DID_UPDATE: u8 = 1 << 0;
const CLIENT_REPORT_TO_PAINT_TIMING: u8 = 1 << 1;

/// The lists of the images a box's style asks for, in the order of the entries of its client set.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StyleImageList {
    Background,
    Mask,
    BorderImageSource,
    MaskBorderSource,
    Cursor,
    ListStyleImage,
}

/// What an `<image>` a box's style asks for is.
#[derive(Clone, Copy)]
enum StyleImageKind {
    /// A gradient, which needs no resource.
    Gradient,
    /// A url() image.
    Url,
    /// An image-set(), and the option the device shows, if any: its index, its resolution and whether it is a gradient.
    ImageSet(Option<(u32, f64, bool)>),
}

/// An entry of the client set of a box's style images.
struct StyleImage {
    list: StyleImageList,
    /// The index of the image in its list.
    index: u32,
    kind: StyleImageKind,
    /// The image data of the image. NB: The request of the resource keeps the image data alive while the client set
    ///     is registered.
    image_data: RefCell<Option<WeakImpl>>,
}

impl StyleImage {
    fn image_data(&self) -> Option<NonNull<c_void>> {
        self.image_data.borrow().as_ref().and_then(WeakImpl::cell)
    }

    /// Whether the image paints anything: a gradient always does, and a url() image once it has image data.
    fn is_paintable(&self, image_data: Option<NonNull<c_void>>) -> bool {
        match self.kind {
            StyleImageKind::ImageSet(None) => false,
            StyleImageKind::Gradient | StyleImageKind::ImageSet(Some((_, _, true))) => true,
            StyleImageKind::Url | StyleImageKind::ImageSet(Some((_, _, false))) => image_data.is_some(),
        }
    }

    /// The natural size of the image data of the image, as the option of an image-set() it is, if any.
    fn natural_size(&self, image_data: NonNull<c_void>) -> FfiNaturalSize {
        // SAFETY: The image data is live, and the images are only used on the main thread.
        unsafe { natural_size_of_image_data_at(image_data, resolution_of(self.kind)) }
    }

    fn layer_image_paint_facts(&self) -> Option<LayerImagePaintFacts> {
        let image_data = self.image_data();
        // Missing layer facts mean no content, no size and no selected option. The client
        // publishes again when the image loads. Keep a selected image-set() index even
        // while waiting for its data.
        if image_data.is_none() && matches!(self.kind, StyleImageKind::Url | StyleImageKind::ImageSet(None)) {
            return None;
        }
        // SAFETY: The image data is null or live, and the images are only used on the main thread.
        let content = unsafe { content_of_image_data(image_data) };
        Some(LayerImagePaintFacts {
            is_paintable: self.is_paintable(image_data),
            natural: image_data.map_or_else(SizeWithAspectRatio::default, |image_data| {
                SizeWithAspectRatio::from_ffi(&self.natural_size(image_data))
            }),
            image_set_selected_option_index: match self.kind {
                StyleImageKind::ImageSet(Some((index, _, _))) => Some(index),
                _ => None,
            },
            // SAFETY: The frame of the content, if any, is live for the call.
            content: unsafe { ImageContent::from_ffi(&content) },
            // SAFETY: The image data is live, and the images are only used on the main thread.
            single_pixel_color: image_data
                .and_then(|image_data| unsafe { single_pixel_color_of_image_data(image_data) }),
        })
    }
}

/// The images the style of a box asks for.
pub(crate) struct StyleImages {
    /// The host of the box's document, which outlives the box's row.
    host: NonNull<DocumentHost>,
    slot: NodeSlotId,
    /// The document of the box, which repaints as the images change.
    document: WeakImpl,
    images: SmallVec<[StyleImage; 1]>,
    /// https://w3c.github.io/paint-timing/#associated-background-image-requests
    /// NB: The element whose associated background image requests have the background images.
    background_image_element: Option<WeakImpl>,
    /// The document's CSS image resources, which hold the client set, or none for images that name no resource. The
    /// document holds the resources, so the images only lose them when the document is collected, which collects the
    /// client sets that are left along with the resources.
    resources: Option<WeakImpl>,
    client_set: Cell<u64>,
}

impl StyleImages {
    fn host(&self) -> &DocumentHost {
        // SAFETY: The host outlives the rows of its document, which own their images.
        unsafe { self.host.as_ref() }
    }

    fn push_layer_image_paint_facts(&self) {
        let mut entries = Vec::new();
        // The layer images come before the cursor and list images. Wait to allocate
        // until there is something to publish, then leave room for the rest.
        let end = self
            .images
            .partition_point(|image| !matches!(image.list, StyleImageList::Cursor | StyleImageList::ListStyleImage));
        for (index, image) in self.images[..end].iter().enumerate() {
            let Some(facts) = image.layer_image_paint_facts() else {
                continue;
            };
            if entries.is_empty() {
                entries.reserve_exact(end - index);
            }
            entries.push(LayerImagePaintFactsEntry {
                list: match image.list {
                    StyleImageList::Background => FfiLayerImageList::Background,
                    StyleImageList::Mask => FfiLayerImageList::Mask,
                    StyleImageList::BorderImageSource => FfiLayerImageList::BorderImageSource,
                    _ => FfiLayerImageList::MaskBorderSource,
                },
                computed_index: image.index,
                facts,
            });
        }
        // An empty list clears any facts for the previous style.
        set_layer_image_paint_facts(self.host(), self.slot, entries);
    }

    fn image(&self, list: StyleImageList, index: u32) -> Option<&StyleImage> {
        self.images
            .iter()
            .find(|image| image.list == list && image.index == index)
    }

    /// The image data of the image of the layer `computed_index` of `list`, or null.
    pub(crate) fn layer_image_data(&self, list: FfiLayerImageList, computed_index: u32) -> *mut c_void {
        let list = match list {
            FfiLayerImageList::Background => StyleImageList::Background,
            FfiLayerImageList::Mask => StyleImageList::Mask,
            FfiLayerImageList::BorderImageSource => StyleImageList::BorderImageSource,
            FfiLayerImageList::MaskBorderSource => StyleImageList::MaskBorderSource,
        };
        self.image(list, computed_index)
            .and_then(StyleImage::image_data)
            .map_or(core::ptr::null_mut(), NonNull::as_ptr)
    }
}

impl Drop for StyleImages {
    fn drop(&mut self) {
        // SAFETY: The images are only used on the main thread.
        let mut main_thread = unsafe { main_thread(self.host()) };
        drop_image_client_set(&mut main_thread, self.resources.as_ref(), self.client_set.get());
    }
}

/// Drops the client set `client_set` of the CSS image resources `resources`, unless they are gone, which collects the
/// client sets that are left along with them.
pub(super) fn drop_image_client_set(main_thread: &mut MainThread<'_>, resources: Option<&WeakImpl>, client_set: u64) {
    if let Some(resources) = resources.and_then(WeakImpl::cell) {
        // SAFETY: The resources are live.
        unsafe { hooks::drop_image_client_set(main_thread, resources, client_set) };
    }
}

/// A weak reference to the decoded image data `image_data`, which a client set hands, or none.
pub(super) fn weak_image_data(image_data: *mut c_void) -> Option<WeakImpl> {
    // SAFETY: The client set hands live image data, on the main thread.
    NonNull::new(image_data).map(|image_data| unsafe { WeakImpl::for_cell(image_data) })
}

/// A weak reference to the live node `node`.
pub(super) fn weak_node(node: &NodeCell) -> WeakImpl {
    // SAFETY: A node is a live GC cell for as long as it is borrowed.
    unsafe { WeakImpl::for_cell(NonNull::from(node).cast()) }
}

/// The node that `node`, a weak reference to a node, refers to, unless it is gone.
pub(super) fn node_of(node: &WeakImpl, main_thread: &MainThread<'_>) -> Option<NodeRef> {
    // SAFETY: A weak reference to a node that is not gone names a live node, which is read on the main thread.
    node.cell()
        .map(|cell| unsafe { NodeRef::from_cell(cell.cast::<NodeCell>().as_ref(), main_thread) })
}

/// Records the display list of the document `document`, a weak reference to it, again, unless it is gone.
pub(super) fn request_document_repaint(main_thread: &mut MainThread<'_>, document: &WeakImpl) {
    if let Some(document) = node_of(document, main_thread) {
        hooks::image_step(main_thread, document, ImageStep::RequestDocumentRepaint, 0, None);
    }
}

/// What the image `value`, an item of a list of a box's style, is, with the option an image-set() shows on a device with
/// `device_pixels_per_css_pixel` device pixels per CSS pixel, and the url() image whose resource it takes, if any.
fn classify(
    value: &StyleValueData,
    device_pixels_per_css_pixel: f64,
) -> Option<(StyleImageKind, *const StyleValueData)> {
    if !is_abstract_image(value) {
        return None;
    }
    match value {
        StyleValueData::Image(_) => Some((StyleImageKind::Url, value)),
        StyleValueData::ImageSet(payload) => {
            let Some((option_index, resolution)) = image_set_select_option(payload, device_pixels_per_css_pixel) else {
                return Some((StyleImageKind::ImageSet(None), core::ptr::null()));
            };
            let selected = payload.options.as_slice()[option_index as usize].values()[0].data();
            let is_url = matches!(selected, StyleValueData::Image(_));
            let kind = StyleImageKind::ImageSet(Some((option_index, resolution, !is_url)));
            Some((kind, if is_url { selected } else { core::ptr::null() }))
        }
        _ => Some((StyleImageKind::Gradient, core::ptr::null())),
    }
}

/// The resolution of the image data of the `<image>` `image` that a device with `device_pixels_per_css_pixel` device
/// pixels per CSS pixel shows, which divides its natural size, or 0 where it is not an option of an image-set(), and the
/// url() image whose resource it takes, if any.
pub(super) fn resolution_and_resource(
    image: &StyleValueData,
    device_pixels_per_css_pixel: f64,
) -> (f64, *const StyleValueData) {
    classify(image, device_pixels_per_css_pixel)
        .map_or((0.0, core::ptr::null()), |(kind, url)| (resolution_of(kind), url))
}

/// The resolution of the image data of an image of kind `kind`, see [`resolution_and_resource`].
fn resolution_of(kind: StyleImageKind) -> f64 {
    match kind {
        StyleImageKind::ImageSet(selection) => selection.map_or(1.0, |(_, resolution, _)| resolution),
        _ => 0.0,
    }
}

/// Hears of a change of the image data of the entry `entry` of the client set of `owner`, a StyleImages.
/// https://w3c.github.io/paint-timing/#sec-modifications-CSS
unsafe extern "C" fn style_image_did_update(
    owner: *mut c_void,
    entry: u32,
    image_data: *mut c_void,
    url: *const u8,
    url_length: usize,
    flags: u8,
) {
    // SAFETY: The client set names the images that own it, which drop it before they go.
    let images = unsafe { &*owner.cast::<StyleImages>() };
    *images.images[entry as usize].image_data.borrow_mut() = weak_image_data(image_data);
    let host = images.host();
    // SAFETY: The client set calls the handler on the main thread.
    let mut main_thread = unsafe { main_thread(host) };
    if flags & CLIENT_DID_UPDATE != 0 {
        images.push_layer_image_paint_facts();
        let marks = FfiBoxMarks {
            repaint: true,
            ..FfiBoxMarks::default()
        };
        render_state_mark_row_box(host, images.slot, marks);
        request_document_repaint(&mut main_thread, &images.document);
    }

    // Whenever an image request in an Element element's associated background image requests becomes completely
    // available, run the algorithm to process an image that finished loading with element and image request as
    // inputs.
    if flags & CLIENT_REPORT_TO_PAINT_TIMING != 0
        && let Some(element) = images
            .background_image_element
            .as_ref()
            .and_then(|element| node_of(element, &main_thread))
    {
        // SAFETY: The client set lends the URL for the call, as UTF-8.
        let url = unsafe { core::str::from_utf8_unchecked(ak::slice_from_raw_parts(url, url_length)) };
        let url = ak::Utf16String::from_utf8(url);
        hooks::image_request_step(
            &mut main_thread,
            element,
            ImageRequestStep::ProcessAnImageThatFinishedLoading,
            image_data,
            url.raw_identity(),
            0.0,
            None,
        );
    }
}

/// Gives the box `slot` the images its style `style` asks for, or none where it is null, as the style holds no image:
/// the resources of the CSS image resources `resources` of the document `document` that they name, of the option of an
/// image-set() that a device with `device_pixels_per_css_pixel` device pixels per CSS pixel shows. Paint timing hears
/// of the background images once they are available, as the associated background image requests of
/// `background_image_element`, if any.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, `document` its live document, `resources` the live
/// CSS image resources of the document, and `style` null or the live style of the box.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn layout_attach_style_images(
    host: &DocumentHost,
    slot: NodeSlotId,
    style: Option<&StyleRecordGroups>,
    document: &NodeCell,
    resources: NonNull<c_void>,
    device_pixels_per_css_pixel: f64,
    background_image_element: Option<&NodeCell>,
) {
    let host_tables = host.host_tables();
    let Some(style) = style.map(ComputedValuesView::of_record_groups) else {
        host_tables.drop_style_images(slot);
        set_layer_image_paint_facts(host, slot, Vec::new());
        return;
    };

    // Keep only actual images in the client set. An image after a 'none'
    // layer still has its original index in the computed list.
    const INLINE_IMAGES: usize = 8;
    let mut images = SmallVec::new();
    let mut urls = SmallVec::<[_; INLINE_IMAGES]>::new();
    let mut add_image = |list, index: usize, value: &StyleValueData| {
        let Some((kind, url)) = classify(value, device_pixels_per_css_pixel) else {
            return;
        };
        images.push(StyleImage {
            list,
            index: u32::try_from(index).expect("a style has fewer than 2^32 images in a list"),
            kind,
            image_data: RefCell::new(None),
        });
        urls.push(url);
    };
    for (list, handle) in [
        (StyleImageList::Background, &style.background().background_image),
        (StyleImageList::Mask, &style.mask().mask_image),
    ] {
        if let Some(value) = handle_value(handle) {
            for (index, item) in comma_items(value).into_iter().enumerate() {
                add_image(list, index, item);
            }
        }
    }
    for (list, handle) in [
        (StyleImageList::BorderImageSource, &style.border().border_image_source),
        (StyleImageList::MaskBorderSource, &style.mask().mask_border_source),
    ] {
        if let Some(value) = handle_value(handle) {
            add_image(list, 0, value);
        }
    }
    for (index, cursor) in style.inherited_ui().cursor.as_slice().iter().enumerate() {
        if cursor.is_cursor_value
            && let Some(StyleValueData::Cursor(payload)) = handle_value(&cursor.cursor)
        {
            add_image(StyleImageList::Cursor, index, payload.image.data());
        }
    }
    if let Some(value) = handle_value(&style.inherited_list().list_style_image) {
        add_image(StyleImageList::ListStyleImage, 0, value);
    }
    // TODO: Observe other <image> accepting properties once we support them.

    let document = weak_node(document);
    let background_image_element = background_image_element.map(weak_node);
    // OPTIMIZATION: A style whose images name no image resources, as gradients do not, needs no client set.
    let names_resources = urls.iter().any(|url| !url.is_null());
    let style_images = Box::new(StyleImages {
        host: NonNull::from(host),
        slot,
        document,
        images,
        background_image_element,
        // SAFETY: Guaranteed by the caller.
        resources: names_resources.then(|| unsafe { WeakImpl::for_cell(resources) }),
        client_set: Cell::new(0),
    });
    if names_resources {
        // NB: A background image the old images told paint timing of is not told of again.
        let previous = host_tables
            .style_images
            .borrow()
            .get(&slot)
            .map_or(0, |previous| previous.client_set.get());
        let paint_timing_count = if style_images.background_image_element.is_some() {
            style_images
                .images
                .iter()
                .take_while(|image| image.list == StyleImageList::Background)
                .count()
        } else {
            0
        };
        let mut image_data: SmallVec<[_; INLINE_IMAGES]> = smallvec![core::ptr::null_mut(); urls.len()];
        // SAFETY: Guaranteed by the caller.
        let mut main_thread = unsafe { main_thread(host) };
        let owner = NonNull::from(&*style_images).cast();
        // SAFETY: Guaranteed by the caller. The images drop the client set before they go, and the host tables keep them
        //         where they are.
        let client_set = unsafe {
            hooks::create_image_client_set(
                &mut main_thread,
                resources,
                owner,
                style_image_did_update,
                previous,
                &urls,
                paint_timing_count,
                &mut image_data,
            )
        };
        style_images.client_set.set(client_set);
        for (image, image_data) in style_images.images.iter().zip(image_data) {
            // SAFETY: The client set hands live image data, on the main thread.
            *image.image_data.borrow_mut() = weak_image_data(image_data);
        }
    }
    style_images.push_layer_image_paint_facts();
    // NB: The new images register before the old ones unregister, so a shared resource is never dropped and fetched
    //     again.
    let previous = host_tables.style_images.borrow_mut().insert(slot, style_images);
    drop(previous);
}

/// What a cursor image of a box's style paints.
#[repr(C)]
pub struct FfiStyleCursorImage {
    /// The C++ HTML::DecodedImageData of the image, or null.
    pub image_data: *mut c_void,
    pub is_paintable: bool,
    /// The size of the cursor in device pixels.
    pub width: i32,
    pub height: i32,
    /// The gradient the image paints, a StyleValueData that the cursor value holds, or null.
    pub gradient: *const c_void,
    /// The hotspot in pixels of the image.
    pub hotspot_x: i32,
    pub hotspot_y: i32,
}

/// What the image of the cursor value `cursor`, a StyleValueData, paints, the item `index` of the cursor list of the
/// style of the box `slot`, or of no box where it is the invalid slot.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, and `cursor` a live cursor value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn layout_style_cursor_image(
    host: &DocumentHost,
    slot: NodeSlotId,
    index: u32,
    cursor: *const c_void,
) -> FfiStyleCursorImage {
    // SAFETY: Guaranteed by the caller.
    let StyleValueData::Cursor(payload) = (unsafe { &*cursor.cast::<StyleValueData>() }) else {
        unreachable!("the value is a cursor value");
    };
    let image = payload.image.data();
    let style_images = host.host_tables().style_images.borrow();
    let is_gradient = !matches!(image, StyleValueData::Image(_) | StyleValueData::ImageSet(_));
    // NB: An entry made for the value the box's style held before is not of this value.
    let entry = style_images
        .get(&slot)
        .and_then(|style_images| style_images.image(StyleImageList::Cursor, index))
        .filter(|entry| match (entry.kind, image) {
            (StyleImageKind::Gradient, _) => is_gradient,
            (StyleImageKind::Url, StyleValueData::Image(_)) => true,
            (StyleImageKind::ImageSet(Some((option, _, option_is_gradient))), StyleValueData::ImageSet(payload)) => {
                payload.options.as_slice().get(option as usize).is_some_and(|option| {
                    !matches!(option.values()[0].data(), StyleValueData::Image(_)) == option_is_gradient
                })
            }
            (StyleImageKind::ImageSet(None), StyleValueData::ImageSet(_)) => true,
            _ => false,
        });
    let image_data = entry.and_then(StyleImage::image_data);
    let (is_paintable, gradient) = match (entry.map(|entry| entry.kind), image) {
        (None, _) => (is_gradient, is_gradient.then_some(image)),
        (Some(StyleImageKind::Gradient), _) => (true, Some(image)),
        (Some(StyleImageKind::ImageSet(Some((option, _, true)))), StyleValueData::ImageSet(payload)) => (
            true,
            Some(payload.options.as_slice()[option as usize].values()[0].data()),
        ),
        _ => (entry.is_some_and(|image| image.is_paintable(image_data)), None),
    };
    // https://drafts.csswg.org/css-ui-3/#cursor
    // The default object size for cursor images is a UA-defined size that should be based on the size of a typical
    // cursor on the UA’s operating system.
    // The concrete object size is determined using the default sizing algorithm. If an operating system is incapable of
    // rendering a cursor above a given size, cursors larger than that size must be shrunk to within the OS-supported
    // size bounds, while maintaining the cursor image’s natural aspect ratio, if any.
    // NB: 32x32 is selected arbitrarily, and the cursor takes the image's actual pixel size, not multiplied by the pixel
    //     ratio.
    let natural = match (entry, image_data) {
        (Some(entry), Some(image_data)) => SizeWithAspectRatio::from_ffi(&entry.natural_size(image_data)),
        _ => SizeWithAspectRatio::default(),
    };
    let default_size = CssPixelSize::new(CssPixels::from_integer(32), CssPixels::from_integer(32));
    let size = run_default_sizing_algorithm(None, None, &natural, default_size);
    // "If the values are unspecified, then the natural hotspot defined inside the image resource itself is used.
    // If both the values are unspecific and the referenced cursor has no defined hotspot, the effect is as if a
    // value of "0 0" were specified."
    // FIXME: Make use of embedded hotspots.
    let [hotspot_x, hotspot_y] = [&payload.x, &payload.y].map(|value| {
        value.optional_data().map_or(0, |value| {
            // NB: A coordinate is a <number>, which has no percentages to resolve.
            number_from_value(value, 0.0).expect("a hotspot coordinate is a number") as i32
        })
    });
    FfiStyleCursorImage {
        image_data: image_data.map_or(core::ptr::null_mut(), NonNull::as_ptr),
        is_paintable,
        width: size.width.to_double().round() as i32,
        height: size.height.to_double().round() as i32,
        gradient: gradient.map_or(core::ptr::null(), |gradient| core::ptr::from_ref(gradient).cast()),
        hotspot_x,
        hotspot_y,
    }
}
