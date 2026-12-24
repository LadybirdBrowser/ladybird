/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What libweb_rust does with the FileList objects of file inputs, see Rust/src/html/file_input.rs. The operations here
//! are registered with libweb_rust, as it cannot name this crate.

use ak::Utf16String;
use libjs_rust::api::Vm;
use libweb_rust::dom::bindings::{FileListOps, InterfaceObjectRef, register_file_list_ops};

use crate::bindings::interface::{allocate, interface_cell, interface_object_ref};
use crate::file_api::file::File;
use crate::file_api::file_list::FileList;

/// Registers what these bindings do with FileList objects, which each agent does as it starts.
pub(crate) fn register() {
    register_file_list_ops(FileListOps {
        create,
        file_count,
        file,
        add_file,
        file_name,
    });
}

fn create() -> InterfaceObjectRef {
    interface_object_ref(allocate(Vm::of_this_thread(), |defer_gc| FileList::new(defer_gc, &[])))
}

fn file_count(list: InterfaceObjectRef) -> u32 {
    interface_cell(&list).object::<FileList>().file_count()
}

fn file(list: InterfaceObjectRef, index: u32) -> Option<InterfaceObjectRef> {
    interface_cell(&list)
        .object::<FileList>()
        .file(index)
        .map(interface_object_ref)
}

fn add_file(list: InterfaceObjectRef, file: InterfaceObjectRef) {
    let (list, file) = (
        interface_cell(&list).object::<FileList>(),
        interface_cell(&file).object::<File>(),
    );
    list.add_file(Vm::of_this_thread(), file);
}

fn file_name(file: InterfaceObjectRef) -> Utf16String {
    interface_cell(&file).object::<File>().name_string().clone()
}
