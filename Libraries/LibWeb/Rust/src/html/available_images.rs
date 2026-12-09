/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The list of available images of a document, which DOM::Document owns and the image requests of its img elements
//! read and add to.
//! https://html.spec.whatwg.org/multipage/images.html#list-of-available-images

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

unsafe extern "C" {
    /// Whether the C++ HTML::DecodedImageData has clients.
    fn web_html_decoded_image_data_has_clients(image_data: *mut c_void) -> bool;
    /// The external memory size of the C++ HTML::DecodedImageData.
    fn web_html_decoded_image_data_external_memory_size(image_data: *mut c_void) -> usize;
}

thread_local! {
    static NEXT_CACHE_TOUCH_SERIAL: Cell<u64> = const { Cell::new(0) };
}

/// The serial of a use of an entry, which tells which entry was used least recently.
fn next_cache_touch_serial() -> u64 {
    NEXT_CACHE_TOUCH_SERIAL.with(|serial| {
        serial.set(serial.get() + 1);
        serial.get()
    })
}

/// A C++ HTML::DecodedImageData, which the document that owns the list traces while an entry has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DecodedImageDataCell(NonNull<c_void>);

/// The key of an image in the list: its URL, the crossorigin attribute state that it was fetched with, and, unless that
/// state is No CORS, the origin of the document, as C++ tells origins apart.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct AvailableImageKey {
    pub(crate) url: ak::Utf16String,
    pub(crate) mode: u8,
    pub(crate) origin: Option<ak::Utf16String>,
}

struct Entry {
    image_data: DecodedImageDataCell,
    ignore_higher_layer_caching: bool,
    cache_touch_serial: u64,
}

/// https://html.spec.whatwg.org/multipage/images.html#list-of-available-images
#[derive(Default)]
pub struct AvailableImages {
    images: RefCell<HashMap<AvailableImageKey, Entry>>,
}

impl AvailableImages {
    /// The image data of the entry for `key`, which counts as a use of it, or null where the list has none.
    pub(crate) fn get(&self, key: &AvailableImageKey) -> *mut c_void {
        self.images
            .borrow_mut()
            .get_mut(key)
            .map_or(core::ptr::null_mut(), |entry| {
                entry.cache_touch_serial = next_cache_touch_serial();
                entry.image_data.0.as_ptr()
            })
    }

    /// Sets the ignore higher-layer caching flag of the entry for `key`, which counts as a use of it, and answers its
    /// image data, or null where the list has none.
    pub(crate) fn get_ignoring_higher_layer_caching(&self, key: &AvailableImageKey) -> *mut c_void {
        self.images
            .borrow_mut()
            .get_mut(key)
            .map_or(core::ptr::null_mut(), |entry| {
                entry.ignore_higher_layer_caching = true;
                entry.cache_touch_serial = next_cache_touch_serial();
                entry.image_data.0.as_ptr()
            })
    }

    /// Adds `image_data`, a C++ HTML::DecodedImageData, under `key`, replacing what the list had for it.
    pub(crate) fn add(&self, key: AvailableImageKey, image_data: *mut c_void, ignore_higher_layer_caching: bool) {
        let image_data = DecodedImageDataCell(NonNull::new(image_data).expect("an available image has image data"));
        self.images.borrow_mut().insert(
            key,
            Entry {
                image_data,
                ignore_higher_layer_caching,
                cache_touch_serial: next_cache_touch_serial(),
            },
        );
    }

    /// Removes the least recently used entries until those whose image data has no clients fit the limits, or until
    /// removing one frees nothing.
    fn prune_to_limits(&self, external_memory_limit: usize, count_limit: usize) {
        // NB: Entries whose image data still has clients (e.g. a live element displaying it) are not counted or pruned.
        //     Pruning them frees no memory, since the clients keep the decoded data alive, but it forces a refetch if
        //     script recreates an element with the same URL, e.g. when a framework re-renders the page.
        // SAFETY: The document keeps the image data of its entries alive.
        let has_clients =
            |entry: &Entry| unsafe { web_html_decoded_image_data_has_clients(entry.image_data.0.as_ptr()) };
        // NB: Only shared borrows of the map span the calls to C++, see rust_html_available_images_visit().
        let cache_size = |images: &HashMap<AvailableImageKey, Entry>| {
            images
                .values()
                .filter(|entry| !has_clients(entry))
                .fold((0usize, 0usize), |(size, count), entry| {
                    // SAFETY: The document keeps the image data of its entries alive.
                    let entry_size =
                        unsafe { web_html_decoded_image_data_external_memory_size(entry.image_data.0.as_ptr()) };
                    (size + entry_size, count + 1)
                })
        };

        let mut size = cache_size(&self.images.borrow());
        while size.0 > external_memory_limit || size.1 > count_limit {
            let least_recently_used = self
                .images
                .borrow()
                .values()
                .filter(|entry| !has_clients(entry))
                .map(|entry| entry.cache_touch_serial)
                .min();
            let Some(serial) = least_recently_used else {
                break;
            };
            // OPTIMIZATION: Every entry has a serial of its own, so removing the entry by its serial removes it without
            //               hashing its URL, which can be a long data: URL, again.
            self.images
                .borrow_mut()
                .retain(|_, entry| entry.cache_touch_serial != serial);

            let new_size = cache_size(&self.images.borrow());
            if new_size == size {
                break;
            }
            size = new_size;
        }
    }
}

/// A new, empty list of available images, which the caller owns.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_available_images_create() -> *const AvailableImages {
    Box::into_raw(Box::<AvailableImages>::default())
}

/// Destroys a list of available images.
///
/// # Safety
///
/// The list must be one that rust_html_available_images_create() made, which nothing uses after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_available_images_destroy(images: *const AvailableImages) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(images.cast_mut()) });
}

/// Calls `visit` with `visitor` and the image data of each entry of the list, a C++ HTML::DecodedImageData.
///
/// # Safety
///
/// The list must be live, and the main thread, which alone changes it, must be stopped or be the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_available_images_visit(
    images: &AvailableImages,
    visitor: *mut c_void,
    visit: unsafe extern "C" fn(visitor: *mut c_void, image_data: *mut c_void),
) {
    // NB: A collection finds the map unborrowed or borrowed shared, never borrowed mutably: every mutable borrow of it
    //     is a span of Rust code that calls nothing else, and so allocates no cell. The calls to C++ that pruning
    //     makes, which only answer facts of image data, are made under shared borrows.
    // SAFETY: Guaranteed by the caller. Nothing changes the map while the visit reads it, as said above.
    let images =
        unsafe { images.images.try_borrow_unguarded() }.expect("a collection never finds the list borrowed mutably");
    for entry in images.values() {
        // SAFETY: The visitor is the caller's, and the image data is live.
        unsafe { visit(visitor, entry.image_data.0.as_ptr()) };
    }
}

/// Removes the least recently used entries of the list whose image data has no clients, until those fit the limits.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_available_images_prune(
    images: &AvailableImages,
    external_memory_limit: usize,
    count_limit: usize,
) {
    images.prune_to_limits(external_memory_limit, count_limit);
}

/// The number of entries of the list.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_available_images_count(images: &AvailableImages) -> usize {
    images.images.borrow().len()
}
