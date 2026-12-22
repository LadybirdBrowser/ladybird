/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;

use crate::ffi::origin::FfiOrigin;
use crate::origin::Origin;

unsafe extern "C" {
    fn url_rust_blob_url_entry_ref(entry: *const c_void);
    fn url_rust_blob_url_entry_unref(entry: *const c_void);
    fn url_rust_blob_url_entry_environment_origin(
        entry: *const c_void,
        origin: *mut c_void,
        on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
    );
}

unsafe extern "C" fn on_origin(origin: *mut c_void, lent: *const FfiOrigin) {
    // SAFETY: origin is the origin of the caller, and LibURL lends the origin for the call.
    unsafe { *origin.cast::<Option<Origin>>() = Some((*lent).to_origin()) };
}

// https://w3c.github.io/FileAPI/#blob-url-entry
#[repr(transparent)]
pub struct BlobUrlEntry(NonNull<c_void>);

impl BlobUrlEntry {
    /// # Safety
    /// `entry` must be null or the blob URL entry of a URL of LibURL's C++ code, borrowed for the duration of the call.
    pub unsafe fn from_borrowed(entry: *const c_void) -> Option<Self> {
        let entry = NonNull::new(entry.cast_mut())?;
        // SAFETY: The caller passes a live entry, which this keeps a reference to.
        unsafe { url_rust_blob_url_entry_ref(entry.as_ptr()) };
        Some(Self(entry))
    }

    pub fn as_ptr(&self) -> *const c_void {
        self.0.as_ptr()
    }

    /// The origin of the entry's environment, https://w3c.github.io/FileAPI/#blob-url-entry-environment
    pub fn environment_origin(&self) -> Origin {
        let mut origin = None;
        // SAFETY: This keeps a reference to the entry, and the origin outlives the call.
        unsafe { url_rust_blob_url_entry_environment_origin(self.as_ptr(), (&raw mut origin).cast(), on_origin) };
        origin.expect("LibURL lends the origin")
    }
}

/// The slot of a URL's blob URL entry, which a UrlRef leaves out.
pub trait BlobUrlEntrySlot {
    fn entry(&self) -> Option<&BlobUrlEntry>;
}

impl BlobUrlEntrySlot for Option<BlobUrlEntry> {
    fn entry(&self) -> Option<&BlobUrlEntry> {
        self.as_ref()
    }
}

impl BlobUrlEntrySlot for () {
    fn entry(&self) -> Option<&BlobUrlEntry> {
        None
    }
}

impl Clone for BlobUrlEntry {
    fn clone(&self) -> Self {
        // SAFETY: This keeps a reference to the entry.
        unsafe { url_rust_blob_url_entry_ref(self.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for BlobUrlEntry {
    fn drop(&mut self) {
        // SAFETY: This keeps a reference to the entry, which it lets go of.
        unsafe { url_rust_blob_url_entry_unref(self.as_ptr()) };
    }
}

impl fmt::Debug for BlobUrlEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("BlobUrlEntry").field(&self.0).finish()
    }
}
