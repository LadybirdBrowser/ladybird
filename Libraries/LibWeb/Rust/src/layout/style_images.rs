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

use crate::dom::document::device_pixels_per_css_pixel_for_style;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use core::cell::{OnceCell, RefCell};
use core::ptr::NonNull;

use libgfx_rust::{IntPoint, IntSize};
use smallvec::{SmallVec, smallvec};

use super::node_data::{NodeKind, NodeSlotId};
use super::update_layout::document_of;
use crate::css::absolutize::number_from_value;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_pixels::{CssPixelSize, CssPixels};
use crate::css::style::reaction_application::{self, DisplayListInvalidation};
use crate::css::style_value::{StyleValueData, image_set_select_option};
use crate::dom::bindings::OnMainThreadByContract;
use crate::dom::node::NodeCell;
use crate::dom::weak_node::WeakNode;
use crate::html::decoded_image::{DecodedImageDataRef, WeakDecodedImageData};
use crate::html::image_hooks::{self, ImageClient, ImageUpdate};
use crate::layout::paint_timing::BoxShowingImage;
use crate::layout::replaced_sizing::{SizeWithAspectRatio, run_default_sizing_algorithm};
use crate::layout::tree_update_marks::{FfiBoxMarks, render_state_mark_row_box};
use crate::painting::host::{FfiLayerImageList, FfiNaturalSize};
use crate::painting::image_content::ImageContent;
use crate::painting::layer_image_paint_facts::{LayerImagePaintFacts, LayerImagePaintFactsEntry};
use crate::painting::paint_changes::{queue_paint_facts_of_node, set_layer_image_paint_facts};
use crate::painting::style_queries::{comma_items, is_abstract_image};
use crate::render_state::DocumentHost;

crate::stage::main_thread_ffi_entries!();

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
    image_data: RefCell<Option<WeakDecodedImageData>>,
}

impl StyleImage {
    fn image_data(&self) -> Option<DecodedImageDataRef> {
        self.image_data.borrow().as_ref().and_then(WeakDecodedImageData::get)
    }

    fn set_image_data(&self, image_data: Option<DecodedImageDataRef>) {
        self.image_data.replace(image_data.map(WeakDecodedImageData::new));
    }

    /// Whether the image paints anything: a gradient always does, and a url() image once it has image data.
    fn is_paintable(&self, image_data: Option<DecodedImageDataRef>) -> bool {
        match self.kind {
            StyleImageKind::ImageSet(None) => false,
            StyleImageKind::Gradient | StyleImageKind::ImageSet(Some((_, _, true))) => true,
            StyleImageKind::Url | StyleImageKind::ImageSet(Some((_, _, false))) => image_data.is_some(),
        }
    }

    /// The natural size of the image data of the image, as the option of an image-set() it is, if any.
    fn natural_size(&self, image_data: DecodedImageDataRef) -> FfiNaturalSize {
        image_data.natural_size_at(resolution_of(self.kind))
    }

    fn layer_image_paint_facts(&self) -> Option<LayerImagePaintFacts> {
        let image_data = self.image_data();
        // Missing layer facts mean no content, no size and no selected option. The client
        // publishes again when the image loads. Keep a selected image-set() index even
        // while waiting for its data.
        if image_data.is_none() && matches!(self.kind, StyleImageKind::Url | StyleImageKind::ImageSet(None)) {
            return None;
        }
        Some(LayerImagePaintFacts {
            is_paintable: self.is_paintable(image_data),
            natural: image_data.map_or_else(SizeWithAspectRatio::default, |image_data| {
                SizeWithAspectRatio::from_ffi(&self.natural_size(image_data))
            }),
            image_set_selected_option_index: match self.kind {
                StyleImageKind::ImageSet(Some((index, _, _))) => Some(index),
                _ => None,
            },
            content: image_data.map_or(ImageContent::None, DecodedImageDataRef::content),
            single_pixel_color: image_data.and_then(DecodedImageDataRef::single_pixel_color),
        })
    }
}

/// The element that paint timing attributes the images of a box to.
pub(crate) struct PaintTimingElement {
    element: WeakNode,
    shown_by: BoxShowingImage,
}

impl PaintTimingElement {
    /// The element of the box that stands for `node`, if any, or that `generator` generated for the kind of
    /// pseudo-element `generated_for`.
    pub(super) fn of_box(node: Option<NodeRef>, generator: Option<NodeRef>, generated_for: u8) -> Option<Self> {
        let of = |element, generated_for| Self {
            element: WeakNode::new(element),
            shown_by: BoxShowingImage {
                generated_for,
                generated_image_row: None,
            },
        };
        match node.filter(|node| node.is_element()) {
            Some(element) => Some(of(element, 0)),
            None => generator.map(|generator| of(generator, generated_for)),
        }
    }

    /// The same element, for the image of its generated content that `row` shows.
    pub(super) fn for_generated_content(mut self, row: NodeSlotId) -> Self {
        self.shown_by.generated_image_row = Some(row);
        self
    }

    /// Tells paint timing that the image of `url` that the box shows became completely available.
    pub(super) fn process_an_image_that_finished_loading(
        &self,
        main_thread: &mut MainThread<'_>,
        url: &str,
        image_data: Option<DecodedImageDataRef>,
    ) {
        if let Some(element) = self.element.get() {
            (image_hooks::hooks(main_thread).process_an_image_that_finished_loading)(
                element.cell(),
                self.shown_by,
                ak::Utf16String::from_utf8(url),
                image_data,
            );
        }
    }
}

/// The images the style of a box asks for.
pub(crate) struct StyleImages {
    /// The host of the box's document, which outlives the box's row.
    host: NonNull<DocumentHost>,
    slot: NodeSlotId,
    /// The document of the box, which repaints as the images change.
    document: WeakNode,
    images: SmallVec<[StyleImage; 1]>,
    /// https://w3c.github.io/paint-timing/#associated-background-image-requests
    /// NB: The element whose associated background image requests have the background images.
    background_image_element: Option<PaintTimingElement>,
    /// The client set of the images, or none for images that name no resource.
    client_set: OnceCell<ImageClientSet>,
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

    /// The image data of the image of the layer `computed_index` of `list`, or none.
    pub(crate) fn layer_image_data(&self, list: FfiLayerImageList, computed_index: u32) -> Option<DecodedImageDataRef> {
        let list = match list {
            FfiLayerImageList::Background => StyleImageList::Background,
            FfiLayerImageList::Mask => StyleImageList::Mask,
            FfiLayerImageList::BorderImageSource => StyleImageList::BorderImageSource,
            FfiLayerImageList::MaskBorderSource => StyleImageList::MaskBorderSource,
        };
        self.image(list, computed_index).and_then(StyleImage::image_data)
    }
}

/// A client set of the CSS image resources of a document.
pub(super) struct ImageClientSet {
    /// The document whose resources hold the set. They only go when the document is collected, and drop the client sets
    /// that are left as they are finalized.
    document: WeakNode,
    id: u64,
}

impl ImageClientSet {
    /// See [`CreateImageClientSet`](image_hooks::CreateImageClientSet).
    ///
    /// # Safety
    ///
    /// `client` must stay where it is until the set is dropped.
    pub(super) unsafe fn new(
        main_thread: &mut MainThread<'_>,
        document: &NodeCell,
        client: &(dyn ImageClient + 'static),
        previous: Option<&Self>,
        images: &[Option<&StyleValueData>],
        paint_timing_count: usize,
        image_data: &mut [Option<DecodedImageDataRef>],
    ) -> Self {
        let create = image_hooks::hooks(main_thread).create_image_client_set;
        let previous = previous.map(|previous| previous.id);
        Self {
            document: WeakNode::of_cell(document),
            // SAFETY: Guaranteed by the caller.
            id: unsafe {
                create(
                    document,
                    client.into(),
                    previous,
                    images,
                    paint_timing_count,
                    image_data,
                )
            },
        }
    }
}

impl Drop for ImageClientSet {
    fn drop(&mut self) {
        // SAFETY: Client sets are only used on the main thread.
        let mut main_thread = MainThread::of(unsafe { OnMainThreadByContract::new() });
        if let Some(document) = self.document.get() {
            (image_hooks::hooks(&mut main_thread).drop_image_client_set)(document.cell(), self.id);
        }
    }
}

/// Records the display list of the document `document`, a weak reference to it, again, unless it is gone.
pub(super) fn request_document_repaint(main_thread: &mut MainThread<'_>, document: &WeakNode) {
    if let Some(document) = document.get() {
        reaction_application::request_document_repaint(main_thread, document, DisplayListInvalidation::PaintCommands);
    }
}

/// What the image `value`, an item of a list of a box's style, is, with the option an image-set() shows on a device with
/// `device_pixels_per_css_pixel` device pixels per CSS pixel, and the url() image whose resource it takes, if any.
fn classify(
    value: &StyleValueData,
    device_pixels_per_css_pixel: f64,
) -> Option<(StyleImageKind, Option<&StyleValueData>)> {
    if !is_abstract_image(value) {
        return None;
    }
    match value {
        StyleValueData::Image(_) => Some((StyleImageKind::Url, Some(value))),
        StyleValueData::ImageSet(payload) => {
            let Some((option_index, resolution)) = image_set_select_option(payload, device_pixels_per_css_pixel) else {
                return Some((StyleImageKind::ImageSet(None), None));
            };
            let selected = payload.options.as_slice()[option_index as usize].values()[0].data();
            let is_url = matches!(selected, StyleValueData::Image(_));
            let kind = StyleImageKind::ImageSet(Some((option_index, resolution, !is_url)));
            Some((kind, is_url.then_some(selected)))
        }
        _ => Some((StyleImageKind::Gradient, None)),
    }
}

/// The resolution of the image data of the `<image>` `image` that a device with `device_pixels_per_css_pixel` device
/// pixels per CSS pixel shows, which divides its natural size, or 0 where it is not an option of an image-set(), and the
/// url() image whose resource it takes, if any.
pub(super) fn resolution_and_resource(
    image: &StyleValueData,
    device_pixels_per_css_pixel: f64,
) -> (f64, Option<&StyleValueData>) {
    classify(image, device_pixels_per_css_pixel).map_or((0.0, None), |(kind, url)| (resolution_of(kind), url))
}

/// The resolution of the image data of an image of kind `kind`, see [`resolution_and_resource`].
fn resolution_of(kind: StyleImageKind) -> f64 {
    match kind {
        StyleImageKind::ImageSet(selection) => selection.map_or(1.0, |(_, resolution, _)| resolution),
        _ => 0.0,
    }
}

impl ImageClient for StyleImages {
    /// https://w3c.github.io/paint-timing/#sec-modifications-CSS
    fn image_did_update(&self, update: ImageUpdate<'_>) {
        self.images[update.entry].set_image_data(update.image_data);
        let host = self.host();
        // SAFETY: The client set calls its client on the main thread.
        let mut main_thread = unsafe { main_thread(host) };
        if update.did_update {
            self.push_layer_image_paint_facts();
            let marks = FfiBoxMarks {
                repaint: true,
                ..FfiBoxMarks::default()
            };
            render_state_mark_row_box(host, self.slot, marks);
            request_document_repaint(&mut main_thread, &self.document);
        }

        // Whenever an image request in an Element element's associated background image requests becomes completely
        // available, run the algorithm to process an image that finished loading with element and image request as
        // inputs.
        if let Some(url) = update.url_for_paint_timing
            && let Some(element) = &self.background_image_element
        {
            element.process_an_image_that_finished_loading(&mut main_thread, url, update.image_data);
        }
    }
}

/// Attaches the image resources that `style`, the style of the box `slot` of `kind`, asks for, and has the box paint
/// what `node`, the node it stands for, if any, shows. Paint timing hears of its background images as those of
/// `background_image_element`, if any.
pub(crate) fn attach_style_resources(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    slot: NodeSlotId,
    kind: NodeKind,
    style: Option<ComputedValuesView<'_>>,
    node: Option<NodeRef>,
    background_image_element: Option<PaintTimingElement>,
) {
    let style = style.filter(|style| style.holds_image_values());
    attach_style_images(main_thread, host, slot, style, background_image_element);
    queue_paint_facts_of_node(main_thread, host, slot, kind, node);
}

/// Gives the box `slot` the images its style `style` asks for, or none where there is no style, as the style holds no
/// image: the CSS image resources that they name, of the option of an image-set() that the page of the document shows.
/// Paint timing hears of the background images once they are available, as the associated background image requests of
/// `background_image_element`, if any.
fn attach_style_images(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    slot: NodeSlotId,
    style: Option<ComputedValuesView<'_>>,
    background_image_element: Option<PaintTimingElement>,
) {
    let host_tables = host.host_tables();
    let Some(style) = style else {
        host_tables.drop_style_images(slot);
        set_layer_image_paint_facts(host, slot, Vec::new());
        return;
    };
    let document = document_of(host);
    let device_pixels_per_css_pixel = device_pixels_per_css_pixel_for_style(document);

    // Keep only actual images in the client set. An image after a 'none'
    // layer still has its original index in the computed list.
    const INLINE_IMAGES: usize = 8;
    let mut images = SmallVec::new();
    let mut urls = SmallVec::<[_; INLINE_IMAGES]>::new();
    let mut add_image = |list, index: usize, value| {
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
        if let Some(value) = handle.optional_data() {
            for (index, item) in comma_items(value).into_iter().enumerate() {
                add_image(list, index, item);
            }
        }
    }
    for (list, handle) in [
        (StyleImageList::BorderImageSource, &style.border().border_image_source),
        (StyleImageList::MaskBorderSource, &style.mask().mask_border_source),
    ] {
        if let Some(value) = handle.optional_data() {
            add_image(list, 0, value);
        }
    }
    for (index, cursor) in style.inherited_ui().cursor.as_slice().iter().enumerate() {
        if cursor.is_cursor_value
            && let Some(StyleValueData::Cursor(payload)) = cursor.cursor.optional_data()
        {
            add_image(StyleImageList::Cursor, index, payload.image.data());
        }
    }
    if let Some(value) = style.inherited_list().list_style_image.optional_data() {
        add_image(StyleImageList::ListStyleImage, 0, value);
    }
    // TODO: Observe other <image> accepting properties once we support them.

    // OPTIMIZATION: A style whose images name no image resources, as gradients do not, needs no client set.
    let names_resources = urls.iter().any(Option::is_some);
    let style_images = Box::new(StyleImages {
        host: NonNull::from(host),
        slot,
        document: WeakNode::new(document),
        images,
        background_image_element,
        client_set: OnceCell::new(),
    });
    if names_resources {
        let paint_timing_count = if style_images.background_image_element.is_some() {
            style_images
                .images
                .iter()
                .take_while(|image| image.list == StyleImageList::Background)
                .count()
        } else {
            0
        };
        let mut image_data: SmallVec<[_; INLINE_IMAGES]> = smallvec![None; urls.len()];
        let previous = host_tables.style_images.borrow();
        // NB: A background image the old images told paint timing of is not told of again.
        let previous = previous.get(&slot).and_then(|previous| previous.client_set.get());
        // SAFETY: The images drop the client set as they go, and the host tables keep them where they are.
        let client_set = unsafe {
            ImageClientSet::new(
                main_thread,
                document.cell(),
                &*style_images,
                previous,
                &urls,
                paint_timing_count,
                &mut image_data,
            )
        };
        let _ = style_images.client_set.set(client_set);
        for (image, image_data) in style_images.images.iter().zip(image_data) {
            image.set_image_data(image_data);
        }
    }
    style_images.push_layer_image_paint_facts();
    // NB: The new images register before the old ones unregister, so a shared resource is never dropped and fetched
    //     again.
    let previous = host_tables.style_images.borrow_mut().insert(slot, style_images);
    drop(previous);
}

/// What a cursor image of a box's style paints.
pub(crate) struct StyleCursorImage<'a> {
    pub(crate) content: StyleCursorImageContent<'a>,
    /// The size of the cursor in device pixels.
    pub(crate) size: IntSize,
    /// The hotspot in pixels of the image.
    pub(crate) hotspot: IntPoint,
}

#[derive(Clone, Copy)]
pub(crate) enum StyleCursorImageContent<'a> {
    ImageData(DecodedImageDataRef),
    Gradient(&'a StyleValueData),
}

/// What the image of the cursor value `cursor` paints, the item `index` of the cursor list of the style of the box
/// `slot`, or of no box where it is the invalid slot. None where it paints nothing.
pub(crate) fn style_cursor_image<'a>(
    host: &DocumentHost,
    slot: NodeSlotId,
    index: u32,
    cursor: &'a StyleValueData,
) -> Option<StyleCursorImage<'a>> {
    let StyleValueData::Cursor(payload) = cursor else {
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
    let content = match (entry.map(|entry| entry.kind), image) {
        (None, _) if is_gradient => StyleCursorImageContent::Gradient(image),
        (Some(StyleImageKind::Gradient), _) => StyleCursorImageContent::Gradient(image),
        (Some(StyleImageKind::ImageSet(Some((option, _, true)))), StyleValueData::ImageSet(payload)) => {
            StyleCursorImageContent::Gradient(payload.options.as_slice()[option as usize].values()[0].data())
        }
        _ => StyleCursorImageContent::ImageData(image_data?),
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
    Some(StyleCursorImage {
        content,
        size: IntSize {
            width: size.width.to_double().round() as i32,
            height: size.height.to_double().round() as i32,
        },
        hotspot: IntPoint {
            x: hotspot_x,
            y: hotspot_y,
        },
    })
}
