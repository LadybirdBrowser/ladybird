/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The list of available images of a document, which the image requests of its img elements read and add to.
//! https://html.spec.whatwg.org/multipage/images.html#list-of-available-images

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::collections::HashMap;

use libgc_api::{Trace, Visitor};

use super::decoded_image::DecodedImageDataRef;
use crate::dom::entry_node::EntryNode;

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

/// The memory that `image_data` owns outside the heap, as LibGC asks its cell.
fn external_memory_size(image_data: DecodedImageDataRef) -> usize {
    let cell = image_data.cell().as_ptr();
    // SAFETY: The image data is live, and LibGC knows the type info of every cell, whose entry it may call with the
    //         cell.
    unsafe {
        let type_info = &*libgc_api::capi::gc_cell_type_info(cell);
        type_info.external_memory_size.map_or(0, |size| size(cell))
    }
}

/// The key of an image in the list: its URL, the crossorigin attribute state that it was fetched with, and, unless that
/// state is No CORS, the origin of the document, as C++ tells origins apart.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct AvailableImageKey {
    pub(crate) url: ak::Utf16String,
    pub(crate) mode: u8,
    pub(crate) origin: Option<ak::Utf16String>,
}

struct Entry {
    /// The document that owns the list traces it.
    image_data: DecodedImageDataRef,
    ignore_higher_layer_caching: bool,
    cache_touch_serial: u64,
}

// NB: The page picks the URLs, so the hasher is seeded.
type ImagesByKey = HashMap<AvailableImageKey, Entry, foldhash::quality::RandomState>;

/// https://html.spec.whatwg.org/multipage/images.html#list-of-available-images
#[derive(Default)]
pub struct AvailableImages {
    images: ImagesByKey,
}

impl AvailableImages {
    /// The image data of the entry for `key`, which counts as a use of it, if the list has one.
    pub(crate) fn get(&mut self, key: &AvailableImageKey) -> Option<DecodedImageDataRef> {
        self.images.get_mut(key).map(|entry| {
            entry.cache_touch_serial = next_cache_touch_serial();
            entry.image_data
        })
    }

    /// Sets the ignore higher-layer caching flag of the entry for `key`, which counts as a use of it, and answers its
    /// image data, if the list has one.
    pub(crate) fn get_ignoring_higher_layer_caching(&mut self, key: &AvailableImageKey) -> Option<DecodedImageDataRef> {
        self.images.get_mut(key).map(|entry| {
            entry.ignore_higher_layer_caching = true;
            entry.cache_touch_serial = next_cache_touch_serial();
            entry.image_data
        })
    }

    /// Adds `image_data` under `key`, replacing what the list had for it.
    pub(crate) fn add(
        &mut self,
        key: AvailableImageKey,
        image_data: DecodedImageDataRef,
        ignore_higher_layer_caching: bool,
    ) {
        self.images.insert(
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
    fn prune_to_limits(&mut self, external_memory_limit: usize, count_limit: usize) {
        // NB: Entries whose image data still has clients (e.g. a live element displaying it) are not counted or pruned.
        //     Pruning them frees no memory, since the clients keep the decoded data alive, but it forces a refetch if
        //     script recreates an element with the same URL, e.g. when a framework re-renders the page.
        let cache_size = |images: &ImagesByKey| {
            images
                .values()
                .filter(|entry| !entry.image_data.facts().has_clients.get())
                .fold((0usize, 0usize), |(size, count), entry| {
                    (size + external_memory_size(entry.image_data), count + 1)
                })
        };

        let mut size = cache_size(&self.images);
        while size.0 > external_memory_limit || size.1 > count_limit {
            let least_recently_used = self
                .images
                .values()
                .filter(|entry| !entry.image_data.facts().has_clients.get())
                .map(|entry| entry.cache_touch_serial)
                .min();
            let Some(serial) = least_recently_used else {
                break;
            };
            // OPTIMIZATION: Every entry has a serial of its own, so removing the entry by its serial removes it without
            //               hashing its URL, which can be a long data: URL, again.
            self.images.retain(|_, entry| entry.cache_touch_serial != serial);

            let new_size = cache_size(&self.images);
            if new_size == size {
                break;
            }
            size = new_size;
        }
    }
}

/// The field of a document's core that owns its list of available images, allocated the first time it is needed.
#[repr(transparent)]
pub struct AvailableImagesField(Cell<*mut c_void>);

impl AvailableImagesField {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(core::ptr::null_mut()))
    }

    fn get(&self) -> Option<&RefCell<AvailableImages>> {
        // SAFETY: The field points at a list that only this module allocates, and that lives as long as the document
        //         whose core holds the field.
        unsafe { self.0.get().cast::<RefCell<AvailableImages>>().as_ref() }
    }

    /// Runs `f`, which only calls the methods of the list, with the list.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut AvailableImages) -> R) -> R {
        if self.0.get().is_null() {
            self.0
                .set(Box::into_raw(Box::<RefCell<AvailableImages>>::default()).cast());
        }
        f(&mut self.get().expect("the list was allocated").borrow_mut())
    }

    /// Frees the list, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the list after this.
    pub(crate) unsafe fn release(&self) {
        let images = self.0.replace(core::ptr::null_mut());
        if !images.is_null() {
            // SAFETY: The list was allocated as a Box, and nothing reads it anymore.
            drop(unsafe { Box::from_raw(images.cast::<RefCell<AvailableImages>>()) });
        }
    }
}

// SAFETY: Visits the image data of every entry, by value, which keeps it where it is.
unsafe impl Trace for AvailableImagesField {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(images) = self.get() else {
            return;
        };
        // SAFETY: Tracing runs while the main thread, which alone changes the list, is stopped, and the methods of the
        //         list never allocate a cell while they borrow it.
        let images = unsafe { images.try_borrow_unguarded() }.expect("the list is not borrowed during a collection");
        for entry in images.images.values() {
            // SAFETY: The list keeps the image data alive.
            unsafe { visitor.visit_foreign_cell(entry.image_data.cell()) };
        }
    }
}

/// Removes the least recently used entries of the list of `document` whose image data has no clients, until those fit
/// the limits.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_available_images_prune(
    document: EntryNode<'_>,
    external_memory_limit: usize,
    count_limit: usize,
) {
    let (_, document) = document.enter();
    document
        .document_core()
        .available_images()
        .with(|images| images.prune_to_limits(external_memory_limit, count_limit));
}

/// The number of entries of the list of `document`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_available_images_count(document: EntryNode<'_>) -> usize {
    let (_, document) = document.enter();
    let images = document.document_core().available_images().get();
    images.map_or(0, |images| images.borrow().images.len())
}
