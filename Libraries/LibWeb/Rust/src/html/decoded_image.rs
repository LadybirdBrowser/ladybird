/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What decoded image data shows and who shows it: the facts that C++ reads of the cell of decoded image data without a
//! call, and the clients that the cell tells when its image changes.
//! https://html.spec.whatwg.org/multipage/images.html#img-req-data
//!
//! The cell is HTML::DecodedImageData, a GC::ForeignCell whose Rust side is the bindings crate's
//! html::decoded_image_data. Its clients are the elements that show the image in their image boxes, which register
//! with the cell and unregister from it before they die, and the CSS image resources of documents.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use libgc_api::WeakImpl;
use std::rc::Rc;

use hashbrown::HashMap;

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::custom_properties::Utf16SliceExt;
use crate::css::retained_fly_string::RetainedUtf16FlyString;
use crate::dom::element::as_element;
use crate::dom::entry_node::EntryNode;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Tells each client among the `count` slots at `slots` that is not null that its image data changed. Rereads each
    /// slot as it gets to it, as a client told before may unregister one after it.
    fn web_html_decoded_image_data_notify_clients(slots: *const Cell<*mut c_void>, count: usize);
    /// Whether a client among the `count` slots at `slots` that is not null may paint its image data.
    fn web_html_decoded_image_data_have_clients_that_may_render(slots: *const Cell<*mut c_void>, count: usize) -> bool;
    /// As above, but a client in the document of an SVG image only paints while something may paint that image.
    fn web_html_decoded_image_data_have_clients_that_paint(slots: *const Cell<*mut c_void>, count: usize) -> bool;
    /// Has the animations of the document of the SVG image go on with the next rendering update, along with those of the
    /// images that it shows. They pause while nothing paints the image.
    fn web_svg_image_continue_animations(root: NonNull<c_void>);
    /// Calls `steps` with `context` once the event loop gets to it.
    fn web_html_decoded_image_data_deferred_invoke(context: *mut c_void, steps: unsafe extern "C" fn(*mut c_void));
}

/// What decoded image data holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum DecodedImageKind {
    /// A raster image whose frame the main thread keeps, see html::bitmap_image.
    Bitmap = 0,
    /// A multi-frame raster image, which the compositor moves through by itself, see html::animated_image.
    AnimatedBitmap = 1,
    /// An SVG image, whose document renders it at the sizes it is drawn at.
    Vector = 2,
}

/// What C++ reads of decoded image data without a call, at DECODED_IMAGE_DATA_FACTS_OFFSET in its cell, see
/// HTML::DecodedImageData.
#[repr(C)]
pub struct DecodedImageDataFacts {
    pub kind: DecodedImageKind,
    pub is_cors_cross_origin: Cell<bool>,
    pub has_clients: Cell<bool>,
    /// The natural size of a raster image.
    pub natural_width: i32,
    pub natural_height: i32,
    /// For a Bitmap, its BitmapImage; for an AnimatedBitmap, its AnimatedImage; for a Vector, the SVG::SVGSVGElement at the root of its document, which the cell keeps alive.
    pub content: *const c_void,
}

/// What tests read of an animated image.
#[repr(C)]
pub struct AnimatedImageFactsForTesting {
    /// What the connection to the compositor takes as an encoded image.
    pub image: *const c_void,
    pub frame_count: usize,
    pub loop_count: u32,
    pub client_count: usize,
}

/// The offset of the facts in the cell of decoded image data, at which C++ reads them.
pub const DECODED_IMAGE_DATA_FACTS_OFFSET: usize = 16;

/// The offset of the facts in the cell of a shared resource request, which start with its image data.
pub const SHARED_RESOURCE_REQUEST_FACTS_OFFSET: usize = 16;

/// The offset of the state in the facts of a shared resource request, and the states that SharedResourceRequestRef
/// tells apart.
pub const SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET: usize = 8;
pub const SHARED_RESOURCE_REQUEST_STATE_NEW: u8 = 0;
pub const SHARED_RESOURCE_REQUEST_STATE_FETCHING: u8 = 1;

/// Live HTML::DecodedImageData. The stack keeps it alive, and so does what traces the reference. Image data belongs to
/// the main thread, and the reference is neither Send nor Sync, so whoever has one is on the main thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct DecodedImageDataRef(NonNull<c_void>);

impl DecodedImageDataRef {
    /// # Safety
    ///
    /// `cell` must be the start of the cell of live decoded image data, and the call must be made on the main thread.
    pub unsafe fn from_cell(cell: NonNull<c_void>) -> Self {
        Self(cell)
    }

    /// The start of the cell of the live image data.
    pub fn cell(self) -> NonNull<c_void> {
        self.0
    }

    pub fn facts(&self) -> &DecodedImageDataFacts {
        // SAFETY: The facts are at that offset in the live cell.
        unsafe { self.0.cast::<u8>().add(DECODED_IMAGE_DATA_FACTS_OFFSET).cast().as_ref() }
    }

    /// Has the animations of an SVG image go on, as something may paint it now.
    pub fn continue_vector_image_animations(self) {
        let facts = self.facts();
        if facts.kind == DecodedImageKind::Vector
            && let Some(root) = NonNull::new(facts.content.cast_mut())
        {
            // SAFETY: The image data keeps the root element of its document alive.
            unsafe { web_svg_image_continue_animations(root) };
        }
    }
}

/// Decoded image data that something else keeps alive, or that is gone.
pub(crate) struct WeakDecodedImageData(WeakImpl);

impl WeakDecodedImageData {
    pub(crate) fn new(image_data: DecodedImageDataRef) -> Self {
        // SAFETY: The image data is live, on the main thread.
        Self(unsafe { WeakImpl::for_cell(image_data.cell()) })
    }

    pub(crate) fn get(&self) -> Option<DecodedImageDataRef> {
        self.0.cell().map(DecodedImageDataRef)
    }
}

/// The color scheme an SVG image drawn with `style` renders in: that of the style where it or its document opts into
/// `light` or `dark`, and otherwise `fallback`, the preferred one.
pub(crate) fn vector_image_color_scheme(
    style: Option<ComputedValuesView<'_>>,
    document_supports_light_or_dark: bool,
    fallback: u8,
) -> u8 {
    let names_light_or_dark = |schemes: &[RetainedUtf16FlyString]| {
        schemes.iter().any(|scheme| {
            let scheme = scheme.to_utf16();
            scheme.eq_ignore_ascii_case("light") || scheme.eq_ignore_ascii_case("dark")
        })
    };
    // INTEROP: Images use the preferred scheme when neither the element nor its document opts into a supported scheme.
    //          Controls still default to light.
    style
        .and_then(|style| {
            let ui = style.inherited_ui();
            (document_supports_light_or_dark || names_light_or_dark(ui.color_schemes.as_slice()))
                .then_some(ui.color_scheme)
        })
        .unwrap_or(fallback)
}

/// The color scheme an SVG image that `element` draws other than in its box renders in, as [`vector_image_color_scheme`]
/// answers it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_element_vector_image_color_scheme(
    element: EntryNode<'_>,
    document_supports_light_or_dark: bool,
    fallback: u8,
) -> u8 {
    let (main_thread, element) = element.enter();
    let style = as_element(&main_thread, element)
        .installed_style()
        .map(|style| style.computed_values());
    vector_image_color_scheme(style, document_supports_light_or_dark, fallback)
}

/// The index that marks a client registered while the clients were being told of a change, which waits to join them.
const WAITING_TO_JOIN: usize = usize::MAX;

/// The clients of decoded image data, each an element that shows the image in its image box or a CSS image resource.
///
/// NB: A client may register or unregister while the clients are told of a change, e.g. when a collection finalizes it,
///     and C++ reads the slots as it tells them. So while it does, an unregistered client leaves a null slot behind, and
///     a client that registers waits outside the slots, until the telling is done.
#[derive(Default)]
pub struct ImageClients {
    slots: RefCell<Vec<Cell<*mut c_void>>>,
    /// The index of the slot of each client, or WAITING_TO_JOIN.
    indices: RefCell<HashMap<NonNull<c_void>, usize>>,
    waiting_to_join: RefCell<Vec<NonNull<c_void>>>,
    notifications_in_progress: Cell<u32>,
}

impl ImageClients {
    pub fn has_clients(&self) -> bool {
        !self.indices.borrow().is_empty()
    }

    pub fn len(&self) -> usize {
        self.indices.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        !self.has_clients()
    }

    /// Adds `client`, and answers whether it was not one already.
    pub fn register(&self, client: NonNull<c_void>) -> bool {
        let mut indices = self.indices.borrow_mut();
        if indices.contains_key(&client) {
            return false;
        }
        if self.notifications_in_progress.get() > 0 {
            indices.insert(client, WAITING_TO_JOIN);
            self.waiting_to_join.borrow_mut().push(client);
            return true;
        }
        let mut slots = self.slots.borrow_mut();
        indices.insert(client, slots.len());
        slots.push(Cell::new(client.as_ptr()));
        true
    }

    pub fn unregister(&self, client: NonNull<c_void>) {
        let Some(index) = self.indices.borrow_mut().remove(&client) else {
            return;
        };
        if index == WAITING_TO_JOIN {
            self.waiting_to_join.borrow_mut().retain(|waiting| *waiting != client);
            return;
        }
        if self.notifications_in_progress.get() > 0 {
            self.slots.borrow()[index].set(core::ptr::null_mut());
            return;
        }
        let mut slots = self.slots.borrow_mut();
        slots.swap_remove(index);
        if let Some(moved) = slots.get(index).and_then(|slot| NonNull::new(slot.get())) {
            self.indices.borrow_mut().insert(moved, index);
        }
    }

    /// Removes every client, as the image data dies: its clients can no longer reach it to unregister.
    pub fn clear(&self) {
        self.indices.borrow_mut().clear();
        self.waiting_to_join.borrow_mut().clear();
        for slot in self.slots.borrow().iter() {
            slot.set(core::ptr::null_mut());
        }
        if self.notifications_in_progress.get() == 0 {
            self.slots.borrow_mut().clear();
        }
    }

    /// Tells the clients that the image data changed.
    pub fn notify(&self) {
        if !self.has_clients() {
            return;
        }
        self.notifications_in_progress
            .set(self.notifications_in_progress.get() + 1);
        {
            let slots = self.slots.borrow();
            // SAFETY: The slots are live for the call: nothing pushes to or removes from them while a notification is
            //         in progress, and each client in them is live, as it unregisters before it dies.
            unsafe { web_html_decoded_image_data_notify_clients(slots.as_ptr(), slots.len()) };
        }
        let in_progress = self.notifications_in_progress.get() - 1;
        self.notifications_in_progress.set(in_progress);
        if in_progress == 0 {
            self.settle();
        }
    }

    /// Tells the clients that the image data changed once the event loop gets to it, unless they have all gone by then.
    pub fn notify_later(self: &Rc<Self>) {
        unsafe extern "C" fn notify(context: *mut c_void) {
            // SAFETY: notify_later() handed over this reference.
            let clients = unsafe { Rc::from_raw(context.cast_const().cast::<ImageClients>()) };
            clients.notify();
        }
        // SAFETY: The context is a reference that notify() takes over.
        unsafe { web_html_decoded_image_data_deferred_invoke(Rc::into_raw(Rc::clone(self)).cast_mut().cast(), notify) };
    }

    /// Whether a client may paint the image data.
    pub fn have_clients_that_may_render(&self) -> bool {
        let slots = self.slots.borrow();
        // SAFETY: As in notify(); asking a client whether it may paint does not change the clients.
        unsafe { web_html_decoded_image_data_have_clients_that_may_render(slots.as_ptr(), slots.len()) }
    }

    /// Whether a client may paint the image data, and something may paint the SVG image the client is in, if any.
    pub fn have_clients_that_paint(&self) -> bool {
        let slots = self.slots.borrow();
        // SAFETY: As in have_clients_that_may_render().
        unsafe { web_html_decoded_image_data_have_clients_that_paint(slots.as_ptr(), slots.len()) }
    }

    /// Drops the slots that clients left while the clients were being told of a change, and takes in the clients that
    /// registered meanwhile.
    fn settle(&self) {
        let mut slots = self.slots.borrow_mut();
        let mut waiting = self.waiting_to_join.borrow_mut();
        let has_left_slots = slots.iter().any(|slot| slot.get().is_null());
        if !has_left_slots && waiting.is_empty() {
            return;
        }
        slots.retain(|slot| !slot.get().is_null());
        slots.extend(waiting.drain(..).map(|client| Cell::new(client.as_ptr())));
        let mut indices = self.indices.borrow_mut();
        for (index, slot) in slots.iter().enumerate() {
            if let Some(client) = NonNull::new(slot.get()) {
                indices.insert(client, index);
            }
        }
    }
}
