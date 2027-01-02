/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The way of a page to its file and back. The browser process opens the file, as a renderer may not, and makes the key.

use core::ffi::c_void;
use std::fs::File;
use std::time::{SystemTime, UNIX_EPOCH};

use ak::Span;
use libjs_rust::api::Vm;
use libsnapshot_rust::Refusal;
use libsnapshot_rust::container::{self, Header, KEY_SIZE};

use super::{load_page, write_page};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::dom::document::CppDocument;

/// Takes bytes that are lent for the call.
type Append = unsafe extern "C" fn(context: *mut c_void, bytes: Span<'_, u8>);

/// Laid out as OutcomeOfWriting in Page/PageSnapshot.cpp.
#[repr(u8)]
pub enum OutcomeOfWriting {
    Written,
    /// What keeps the page from being saved is mostly over a little later.
    RefusedForNow,
    Refused,
}

/// # Safety
///
/// `append` must take `context`.
unsafe fn append_text(context: *mut c_void, append: Append, text: &str) {
    // SAFETY: Guaranteed by the caller.
    unsafe { append(context, Span::new(text.as_bytes())) };
}

/// # Safety
///
/// `file` must be a file descriptor, or a HANDLE on Windows, that the caller owns and gives away.
unsafe fn take_file(file: isize) -> File {
    #[cfg(unix)]
    {
        // SAFETY: Guaranteed by the caller.
        unsafe { std::os::fd::FromRawFd::from_raw_fd(file as i32) }
    }
    #[cfg(windows)]
    {
        // SAFETY: Guaranteed by the caller.
        unsafe { std::os::windows::io::FromRawHandle::from_raw_handle(file as *mut c_void) }
    }
}

/// Writes what the file of the page has to memory, as `body`, or appends everything that keeps the page from being saved,
/// one per line. The page must stand still.
///
/// # Safety
///
/// `append_refusals` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_snapshot_write(
    document: &LentCppCell<cpp_class::Document>,
    body: &mut *mut Vec<u8>,
    context: *mut c_void,
    append_refusals: Append,
) -> OutcomeOfWriting {
    match write_page(document.vm(), &CppDocument::from_lent(document)) {
        Ok(bytes) => {
            *body = Box::into_raw(Box::new(bytes));
            OutcomeOfWriting::Written
        }
        Err(refusals) => {
            let text: Vec<_> = refusals.iter().map(Refusal::to_string).collect();
            // SAFETY: Guaranteed by the caller.
            unsafe { append_text(context, append_refusals, &text.join("\n")) };
            match refusals.iter().all(|refusal| refusal.is_temporary) {
                true => OutcomeOfWriting::RefusedForNow,
                false => OutcomeOfWriting::Refused,
            }
        }
    }
}

/// # Safety
///
/// `body` must come from web_page_snapshot_write(), and is gone afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_snapshot_free_body(body: *mut Vec<u8>) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(body) });
}

/// Writes the body of a page to the file, compressed and sealed. Returns whether it did, and appends why not.
///
/// # Safety
///
/// `body` must come from web_page_snapshot_write(), and the caller must own the file. Both are gone afterwards.
/// `append_error` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_snapshot_write_file(
    body: *mut Vec<u8>,
    file: isize,
    key: &[u8; KEY_SIZE],
    context: *mut c_void,
    append_error: Append,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (body, mut file) = unsafe { (Box::from_raw(body), take_file(file)) };
    let header = Header {
        // NB: The file is gone by the end of this run of the browser, so no other build comes across it.
        release: String::new(),
        commit: String::new(),
        saved_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs()),
    };
    if let Err(error) = container::write(&mut file, key, &header, &body) {
        // SAFETY: Guaranteed by the caller.
        unsafe { append_text(context, append_error, &format!("the file can't be written: {error:?}")) };
        return false;
    }
    true
}

fn load_page_from_file(vm: &Vm, document: &CppDocument, file: &mut File, key: &[u8; KEY_SIZE]) -> Result<(), String> {
    let (_, body) = container::read(file, key).map_err(|error| format!("the file can't be read: {error:?}"))?;
    load_page(vm, document, &body).map_err(|refusal| refusal.to_string())
}

/// Loads the page in the file into the document, which has to be empty and to stand still. Returns whether it did, and
/// appends why not. What a page that is not loaded did to the document is of no use.
///
/// # Safety
///
/// The caller must own the file, which is gone afterwards, and `append_error` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_snapshot_load(
    document: &LentCppCell<cpp_class::Document>,
    file: isize,
    key: &[u8; KEY_SIZE],
    context: *mut c_void,
    append_error: Append,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut file = unsafe { take_file(file) };
    match load_page_from_file(document.vm(), &CppDocument::from_lent(document), &mut file, key) {
        Ok(()) => true,
        Err(error) => {
            // SAFETY: Guaranteed by the caller.
            unsafe { append_text(context, append_error, &error) };
            false
        }
    }
}
