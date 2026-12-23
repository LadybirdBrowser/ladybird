/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What libweb_rust does with the FileList objects of file inputs, see Rust/src/html/file_input.rs. The operations here
//! are registered with libweb_rust, as it cannot name this crate.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::Vm;
use libweb_rust::dom::bindings::{self as dom_bindings, FileListOps};

use crate::bindings::interface::{allocate, cell_from_abi, cell_into_abi};
use crate::file_api::file::File;
use crate::file_api::file_list::FileList;

static FILE_LIST_OPS: FileListOps = FileListOps {
    create,
    file_count,
    file,
    add_file,
    file_name,
};

/// Registers what these bindings do with FileList objects, for C++, which calls this once, before any element exists.
///
/// # Safety
///
/// No element may exist yet, and the call must be made on the main thread, before any other thread starts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_register_file_list_ops() {
    // SAFETY: Guaranteed by the caller.
    unsafe { dom_bindings::register_file_list_ops(&FILE_LIST_OPS) };
}

fn create() -> NonNull<c_void> {
    let list = allocate(Vm::of_this_thread(), |defer_gc| FileList::new(defer_gc, &[]));
    NonNull::new(cell_into_abi(list)).expect("a cell has an address")
}

/// # Safety
///
/// `list` must be the cell of a live FileList.
unsafe fn file_count(list: NonNull<c_void>) -> u32 {
    // SAFETY: Guaranteed by the caller.
    unsafe { cell_from_abi::<FileList>(list.as_ptr()) }.file_count()
}

/// # Safety
///
/// `list` must be the cell of a live FileList.
unsafe fn file(list: NonNull<c_void>, index: u32) -> Option<NonNull<c_void>> {
    // SAFETY: Guaranteed by the caller.
    let list = unsafe { cell_from_abi::<FileList>(list.as_ptr()) };
    NonNull::new(cell_into_abi(list.file(index)?))
}

/// # Safety
///
/// `list` must be the cell of a live FileList, and `file` that of a live File.
unsafe fn add_file(list: NonNull<c_void>, file: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let (list, file) = unsafe {
        (
            cell_from_abi::<FileList>(list.as_ptr()),
            cell_from_abi::<File>(file.as_ptr()),
        )
    };
    list.add_file(Vm::of_this_thread(), file);
}

/// # Safety
///
/// `file` must be the cell of a live File.
unsafe fn file_name(file: NonNull<c_void>) -> Utf16String {
    // SAFETY: Guaranteed by the caller.
    unsafe { cell_from_abi::<File>(file.as_ptr()) }.name_string().clone()
}
