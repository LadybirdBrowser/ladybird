/*
 * Copyright (c) 2023-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWeb's C++ creates FormData objects and reads their entry lists.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::Vm;

use super::form_data::{Entry, FormData, FormDataEntryValue};
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{allocate, cell_from_abi, cell_into_abi};

#[repr(C)]
pub(crate) struct EntryValueAbi {
    file: *mut c_void,
    string: usize,
}

#[repr(C)]
pub(crate) struct EntryAbi {
    name: usize,
    value: EntryValueAbi,
}

impl EntryValueAbi {
    fn from_value(value: &FormDataEntryValue) -> Self {
        match value {
            FormDataEntryValue::File(file) => Self {
                file: cell_into_abi(*file),
                string: 0,
            },
            FormDataEntryValue::USVString(string) => Self {
                file: core::ptr::null_mut(),
                string: string.as_utf16_string().clone().into_raw(),
            },
        }
    }
}

impl EntryAbi {
    pub(crate) fn from_entry((name, value): &Entry) -> Self {
        Self {
            name: name.as_utf16_string().clone().into_raw(),
            value: EntryValueAbi::from_value(value),
        }
    }

    /// The entry that C++ hands over.
    ///
    /// # Safety
    ///
    /// The entry must be one that C++ hands over: its strings are raw strings that it owns a reference to, and its file
    /// is the live cell of a File.
    pub(crate) unsafe fn into_entry(self) -> Entry {
        // SAFETY: The caller hands over the name.
        let name = unsafe { Utf16String::from_raw_owned(self.name) };
        let value = if self.value.file.is_null() {
            // SAFETY: The caller hands over the string.
            let string = unsafe { Utf16String::from_raw_owned(self.value.string) };
            FormDataEntryValue::USVString(UsvString::from_utf16_string(&string))
        } else {
            // SAFETY: The caller passes a live cell of a File.
            FormDataEntryValue::File(unsafe { cell_from_abi(self.value.file) })
        };
        (UsvString::from_utf16_string(&name), value)
    }
}

/// A new FormData whose entry list is the entries that C++ hands over.
///
/// # Safety
///
/// and `entries` entries that C++ hands over, whose files it keeps alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_form_data_create(entries: ak::Span<'_, EntryAbi>) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |defer_gc| {
        let entry_list = entries
            .as_slice()
            .iter()
            .map(|entry| {
                // SAFETY: The caller hands over the entries, each of which is read once.
                unsafe { core::ptr::read(entry).into_entry() }
            })
            .collect();
        FormData::new(defer_gc, entry_list)
    }))
}
