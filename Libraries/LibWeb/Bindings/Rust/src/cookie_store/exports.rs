/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry point through which LibWeb's C++ code reports cookie changes to the CookieStore of a Window, declared in
//! Libraries/LibWeb/CookieStore/CookieStore.cpp.

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::global_object::CppWindow;
use crate::cookie_store::cookie_store::{Cookie, CookieStore};
use crate::html::window_or_worker_global_scope::global_scope_object_in;

/// A changed cookie, with its name and value in UTF-8 and its expiry time in milliseconds since the epoch.
#[repr(C)]
pub struct CookieAbi<'a> {
    name: ak::Span<'a, u8>,
    value: ak::Span<'a, u8>,
    expiry_time: i64,
}

/// https://cookiestore.spec.whatwg.org/#process-cookie-changes
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_cookie_store_process_cookie_changes(
    window: &LentCppCell<cpp_class::Window>,
    changes: ak::Span<'_, CookieAbi<'_>>,
) {
    let vm = window.vm();
    let realm = CppWindow::from_lent(window).realm();
    // NB: The Window's associated CookieStore, as its cookieStore getter returns it.
    let cookie_store = global_scope_object_in(
        vm,
        realm,
        |objects| &objects.cookie_store,
        || CookieStore::create(vm, realm),
    );
    let changes = changes
        .as_slice()
        .iter()
        .map(|cookie| Cookie {
            name: String::from_utf8_lossy(cookie.name.as_slice()).into_owned(),
            value: String::from_utf8_lossy(cookie.value.as_slice()).into_owned(),
            expiry_time_in_milliseconds: cookie.expiry_time,
        })
        .collect();
    CookieStore::process_cookie_changes(cookie_store, vm, changes);
}
