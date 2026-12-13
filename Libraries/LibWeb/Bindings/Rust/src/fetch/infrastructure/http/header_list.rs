/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Header lists, https://fetch.spec.whatwg.org/#concept-header-list, which LibHTTP holds.

use core::ffi::c_void;
use core::ptr::NonNull;

use libhttp_rust::header::Header;
use libhttp_rust::header_list::HeaderList;

unsafe extern "C" {
    fn web_fetch_header_list_create() -> *mut c_void;
    fn web_fetch_header_list_unref(header_list: *mut c_void);
    fn web_fetch_header_list_contains(header_list: *mut c_void, name: ak::Span<'_, u8>) -> bool;
    fn web_fetch_header_list_get(
        header_list: *mut c_void,
        name: ak::Span<'_, u8>,
        bytes: *mut c_void,
        on_bytes: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    ) -> bool;
    fn web_fetch_header_list_for_each_value(
        header_list: *mut c_void,
        name: ak::Span<'_, u8>,
        values: *mut c_void,
        on_value: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    fn web_fetch_header_list_take(header_list: *mut c_void) -> *mut c_void;
    fn web_fetch_header_list_for_each(
        header_list: *mut c_void,
        context: *mut c_void,
        on_header: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, u8>) -> bool,
    ) -> bool;
    fn web_fetch_header_list_clear(header_list: *mut c_void);
    fn web_fetch_header_list_append(header_list: *mut c_void, name: ak::Span<'_, u8>, value: ak::Span<'_, u8>);
    fn web_fetch_header_list_delete(header_list: *mut c_void, name: ak::Span<'_, u8>);
    fn web_fetch_header_list_set(header_list: *mut c_void, name: ak::Span<'_, u8>, value: ak::Span<'_, u8>);
    fn web_fetch_header_list_sort_and_combine(
        header_list: *mut c_void,
        headers: *mut c_void,
        on_header: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, u8>),
    );
}

unsafe extern "C" fn on_bytes(bytes: *mut c_void, lent: ak::Span<'_, u8>) {
    // SAFETY: bytes is the vector of the caller, and LibWeb lends the bytes for the call.
    unsafe { *bytes.cast::<Vec<u8>>() = lent.as_slice().to_vec() };
}

unsafe extern "C" fn on_value(values: *mut c_void, lent: ak::Span<'_, u8>) {
    // SAFETY: values is the list of the caller, and LibWeb lends the value for the call.
    unsafe { (*values.cast::<Vec<Vec<u8>>>()).push(lent.as_slice().to_vec()) };
}

unsafe extern "C" fn on_header(headers: *mut c_void, name: ak::Span<'_, u8>, value: ak::Span<'_, u8>) {
    // SAFETY: headers is the list of the caller, and LibWeb lends the name and the value for the call.
    unsafe {
        (*headers.cast::<Vec<(Vec<u8>, Vec<u8>)>>()).push((name.as_slice().to_vec(), value.as_slice().to_vec()));
    }
}

/// A reference to a header list, https://fetch.spec.whatwg.org/#concept-header-list
pub(crate) struct CppHeaderList(NonNull<c_void>);

impl CppHeaderList {
    /// A new, empty header list.
    pub(crate) fn create() -> Self {
        // SAFETY: LibWeb hands over a reference to a new header list.
        unsafe { Self::adopt(web_fetch_header_list_create()) }
    }

    /// # Safety
    ///
    /// `header_list` must be a header list that LibWeb hands over a reference to.
    pub(crate) unsafe fn adopt(header_list: *mut c_void) -> Self {
        Self(NonNull::new(header_list).expect("LibWeb hands over a header list"))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://fetch.spec.whatwg.org/#header-list-contains
    pub(crate) fn contains(&self, name: &[u8]) -> bool {
        // SAFETY: This holds a reference to the header list, and the name is lent for the call.
        unsafe { web_fetch_header_list_contains(self.as_ptr(), ak::Span::new(name)) }
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-get
    pub(crate) fn get(&self, name: &[u8]) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        // SAFETY: This holds a reference to the header list, the name is lent for the call, and the bytes outlive it.
        unsafe { web_fetch_header_list_get(self.as_ptr(), ak::Span::new(name), (&raw mut bytes).cast(), on_bytes) }
            .then_some(bytes)
    }

    /// The values of all headers whose name is a byte-case-insensitive match for the name, in order.
    pub(crate) fn values_of(&self, name: &[u8]) -> Vec<Vec<u8>> {
        let mut values = Vec::new();
        // SAFETY: This holds a reference to the header list, the name is lent for the call, and the values outlive it.
        unsafe {
            web_fetch_header_list_for_each_value(
                self.as_ptr(),
                ak::Span::new(name),
                (&raw mut values).cast(),
                on_value,
            );
        }
        values
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-append
    pub(crate) fn append(&self, name: &[u8], value: &[u8]) {
        // SAFETY: This holds a reference to the header list, and the name and the value are lent for the call.
        unsafe { web_fetch_header_list_append(self.as_ptr(), ak::Span::new(name), ak::Span::new(value)) };
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-delete
    pub(crate) fn delete(&self, name: &[u8]) {
        // SAFETY: This holds a reference to the header list, and the name is lent for the call.
        unsafe { web_fetch_header_list_delete(self.as_ptr(), ak::Span::new(name)) };
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-set
    pub(crate) fn set(&self, name: &[u8], value: &[u8]) {
        // SAFETY: This holds a reference to the header list, and the name and the value are lent for the call.
        unsafe { web_fetch_header_list_set(self.as_ptr(), ak::Span::new(name), ak::Span::new(value)) };
    }

    /// A new header list with the headers of this header list, which this empties.
    pub(crate) fn take(&self) -> Self {
        // SAFETY: This holds a reference to the header list, and LibWeb hands over a reference to the new one.
        unsafe { Self::adopt(web_fetch_header_list_take(self.as_ptr())) }
    }

    /// Empties the header list.
    pub(crate) fn clear(&self) {
        // SAFETY: This holds a reference to the header list.
        unsafe { web_fetch_header_list_clear(self.as_ptr()) };
    }

    /// Calls the callback with the name and the value of each header, in order, until it returns false.
    pub(crate) fn for_each<F: FnMut(&[u8], &[u8]) -> bool>(&self, mut callback: F) {
        unsafe extern "C" fn trampoline<F: FnMut(&[u8], &[u8]) -> bool>(
            context: *mut c_void,
            name: ak::Span<'_, u8>,
            value: ak::Span<'_, u8>,
        ) -> bool {
            // SAFETY: context is the callback of the caller, and LibWeb lends the name and the value for the call.
            unsafe { (*context.cast::<F>())(name.as_slice(), value.as_slice()) }
        }
        // SAFETY: This holds a reference to the header list, and the callback outlives the call.
        unsafe {
            web_fetch_header_list_for_each(self.as_ptr(), (&raw mut callback).cast(), trampoline::<F>);
        }
    }

    /// A copy of the header list.
    pub(crate) fn to_header_list(&self) -> HeaderList {
        let mut header_list = HeaderList::new();
        self.for_each(|name, value| {
            header_list.append_with_normalized_name(Header::new(name, value));
            true
        });
        header_list
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-sort-and-combine
    pub(crate) fn sort_and_combine(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut headers = Vec::new();
        // SAFETY: This holds a reference to the header list, and the headers outlive the call.
        unsafe { web_fetch_header_list_sort_and_combine(self.as_ptr(), (&raw mut headers).cast(), on_header) };
        headers
    }
}

impl Drop for CppHeaderList {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to the header list, which it lets go of.
        unsafe { web_fetch_header_list_unref(self.0.as_ptr()) };
    }
}
