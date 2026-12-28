/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds font files and maps their data.

use super::from_raw_file;
use crate::font_data::{FontData, FontDataBacking};
use ak::Span;
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use std::ffi::c_void;

// NB: LibCore lists directories and opens files, as on Windows it gets those that the sandbox of a helper process allows
//     from the process that launched it. The standard library is refused them.
unsafe extern "C" {
    /// Calls `receive` with the path of what a `resource://` URI names, if there is such a file or directory.
    fn ladybird_gfx_path_of_resource(
        uri: Span<u8>,
        context: *mut c_void,
        receive: extern "C" fn(*mut c_void, path: Span<u8>),
    );
    /// Calls `visit` with the path if it is that of a file, or with the path of each file under it if it is that of a
    /// directory.
    fn ladybird_gfx_visit_files_at(
        path: Span<u8>,
        context: *mut c_void,
        visit: extern "C" fn(*mut c_void, path: Span<u8>),
    );
    /// The file descriptor of the file, or its handle on Windows, which the caller owns, or `NO_RAW_FILE`.
    fn ladybird_gfx_open_font_file(path: Span<u8>) -> isize;
}

fn path_of_resource(uri: &[u8]) -> Option<Vec<u8>> {
    extern "C" fn receive(context: *mut c_void, path: Span<u8>) {
        // SAFETY: This is the variable below, which nothing else uses during the call.
        unsafe { *context.cast() = Some(path.as_slice().to_vec()) };
    }
    let mut path = None::<Vec<u8>>;
    // SAFETY: The function gets the context that it goes with.
    unsafe { ladybird_gfx_path_of_resource(Span::new(uri), (&raw mut path).cast(), receive) };
    path
}

/// Visits the path of the file that a `file://` or `resource://` URI names, or of each file under the directory that it
/// names.
pub(crate) fn visit_font_files<Visit: FnMut(&[u8])>(uri: &[u8], mut visit: Visit) {
    extern "C" fn visit_path<Visit: FnMut(&[u8])>(visit: *mut c_void, path: Span<u8>) {
        // SAFETY: This is the callback below, which nothing else uses during the call.
        unsafe { (*visit.cast::<Visit>())(path.as_slice()) };
    }
    let resource_path;
    let path = match uri.strip_prefix(b"file://") {
        Some(path) => path,
        None => {
            resource_path = path_of_resource(uri);
            let Some(path) = &resource_path else { return };
            path
        }
    };
    // SAFETY: The function gets the callback that it goes with.
    unsafe { ladybird_gfx_visit_files_at(Span::new(path), (&raw mut visit).cast(), visit_path::<Visit>) };
}

/// Opens a font file to read it.
pub(super) fn open_file(path: &[u8]) -> Option<std::fs::File> {
    // SAFETY: The function gives up the file.
    unsafe { from_raw_file(ladybird_gfx_open_font_file(Span::new(path))) }.map(Into::into)
}

impl FontData {
    /// The data of the file at a canonical path, which another process opens it by.
    pub(crate) fn of_installed_file(path: &[u8]) -> Option<Self> {
        let mapping = SharedMemoryMapping::of_file(&open_file(path)?).ok()?;
        let path = path.to_vec();
        Some(FontDataBacking::InstalledFile { mapping, path }.into())
    }

    /// The data of a file that another process opened.
    pub(crate) fn of_brokered_file(file: libipc_rust::wire::File) -> Option<Self> {
        let mapping = SharedMemoryMapping::of_file(&file.0.into()).ok()?;
        Some(FontDataBacking::BrokeredFile(mapping).into())
    }
}
