/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The bytes of a Blob that are a range of a file the user chose, which the Hub keeps open for this process.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Realm, Vm};

use crate::bindings::Exception;
use crate::bindings::dom_node::dom_exception;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};

unsafe extern "C" {
    fn web_file_grant_ref(grant: NonNull<c_void>);
    fn web_file_grant_unref(grant: NonNull<c_void>);
    fn web_file_grant_size(grant: NonNull<c_void>) -> u64;
    fn web_file_grant_read(
        grant: NonNull<c_void>,
        settings_object: *mut c_void,
        offset: u64,
        bytes: ak::SpanMut<'_, u8>,
    ) -> bool;
}

/// A reference to a C++ Web::FileAPI::FileGrant.
struct FileGrant(NonNull<c_void>);

// SAFETY: A FileGrant never changes once made, and counts its references atomically, so any thread can read it and let
//         go of it.
unsafe impl Send for FileGrant {}
// SAFETY: As above.
unsafe impl Sync for FileGrant {}

impl Clone for FileGrant {
    fn clone(&self) -> Self {
        // SAFETY: The grant is live while this refers to it.
        unsafe { web_file_grant_ref(self.0) };
        Self(self.0)
    }
}

impl Drop for FileGrant {
    fn drop(&mut self) {
        // SAFETY: This holds a reference, which nothing uses after this.
        unsafe { web_file_grant_unref(self.0) };
    }
}

/// Reading the file failed, because it changed since the user chose it or could not be read.
#[derive(Debug)]
pub(crate) struct FileReadError;

impl FileReadError {
    pub(crate) const MESSAGE: &str = "The file could not be read, or has changed since it was chosen";
}

/// The exception that a read of a Blob throws when the file it refers to cannot be read.
/// https://w3c.github.io/FileAPI/#dfn-NotReadableError
impl From<FileReadError> for Exception {
    fn from(_: FileReadError) -> Self {
        dom_exception("NotReadableError", FileReadError::MESSAGE)
    }
}

/// A range of a file that the Hub keeps open for this process. A range without a grant is of a file that could not be
/// read as a message took it out of the process that could read it, and no read of it succeeds.
#[derive(Clone)]
pub(crate) struct FileRange {
    grant: Option<FileGrant>,
    offset: u64,
    length: u64,
}

impl FileRange {
    /// The whole file of the grant, whose reference C++ hands over.
    ///
    /// # Safety
    ///
    /// `grant` must be a reference to a live FileGrant that C++ hands over, which nothing else lets go of.
    pub(crate) unsafe fn of_whole_file(grant: *mut c_void) -> Self {
        let grant = FileGrant(NonNull::new(grant).expect("C++ hands over a grant"));
        // SAFETY: The grant is live.
        let length = unsafe { web_file_grant_size(grant.0) };
        Self {
            grant: Some(grant),
            offset: 0,
            length,
        }
    }

    /// As many bytes as the length of a file that could not be read.
    pub(crate) fn unreadable(length: u64) -> Self {
        Self {
            grant: None,
            offset: 0,
            length,
        }
    }

    pub(crate) fn length(&self) -> u64 {
        self.length
    }

    /// The part of the range that starts at the start, relative to this range, and is as long as the length.
    pub(crate) fn subrange(&self, start: u64, length: u64) -> Self {
        assert!(
            start <= self.length && length <= self.length - start,
            "a subrange lies within its range"
        );
        Self {
            grant: self.grant.clone(),
            offset: self.offset + start,
            length,
        }
    }

    /// The grant, null if there is none, and where the range lies in its file, for C++ to read.
    pub(crate) fn as_abi(&self) -> (*mut c_void, u64, u64) {
        let grant = self
            .grant
            .as_ref()
            .map_or(core::ptr::null_mut(), |grant| grant.0.as_ptr());
        (grant, self.offset, self.length)
    }

    pub(crate) fn read(&self, realm: Gc<Realm>) -> Result<Vec<u8>, FileReadError> {
        self.read_for(&settings_object_of_realm(Vm::of_this_thread(), realm))
    }

    /// The bytes of the range, read over the connection to the Hub of the settings object's agent.
    pub(crate) fn read_for(&self, settings_object: &CppEnvironmentSettingsObject) -> Result<Vec<u8>, FileReadError> {
        let grant = self.grant.as_ref().ok_or(FileReadError)?;
        let length = usize::try_from(self.length).map_err(|_| FileReadError)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(length).map_err(|_| FileReadError)?;
        bytes.resize(length, 0);

        // SAFETY: The grant and the settings object are live, and C++ fills the bytes, which it borrows for the call.
        let read = unsafe {
            web_file_grant_read(
                grant.0,
                settings_object.as_ptr(),
                self.offset,
                ak::SpanMut::new(&mut bytes),
            )
        };
        if read { Ok(bytes) } else { Err(FileReadError) }
    }
}
