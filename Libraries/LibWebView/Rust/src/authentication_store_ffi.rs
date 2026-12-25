/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI of the authentication entries of a session. An entry is named by its ID there, and zero is none.

use std::ffi::c_void;
use std::num::NonZeroU64;

use ak::Utf16String;
use ak::time::UnixDateTime;
use liburl_rust::RustUrl;

use crate::authentication_store::{AuthenticationStore, Credentials, EntryId};
use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;

#[unsafe(no_mangle)]
pub extern "C" fn webview_authentication_store_create() -> *mut AuthenticationStore {
    abort_on_panic(|| Box::into_raw(Box::default()))
}

/// # Safety
/// `store` must come from `webview_authentication_store_create()`, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_authentication_store_destroy(store: *mut AuthenticationStore) {
    // SAFETY: The caller gives back what Box::into_raw() returned.
    abort_on_panic(|| drop(unsafe { Box::from_raw(store) }));
}

/// Hands `on_credentials` the credentials of the entry, whose protection space the URL then joins, or, if `entry` is
/// null, those of the entry with the closest protection space to the URL. Does not call it if there are none.
///
/// # Safety
/// `url` must be a valid URL that lives for the call, `entry` must be null or valid, and `on_credentials` must accept
/// `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_authentication_store_look_up(
    store: &mut AuthenticationStore,
    top_level_site: &Utf16String,
    url: &RustUrl,
    entry: Option<&u64>,
    context: *mut c_void,
    on_credentials: unsafe extern "C" fn(context: *mut c_void, entry: u64, username: FfiBytes, password: FfiBytes),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the URL.
        let url = unsafe { url.borrow() };
        let found = match entry {
            // NB: Zero names no entry, so it finds nothing.
            Some(&entry) => NonZeroU64::new(entry)
                .and_then(|entry| store.credentials_of_entry(top_level_site, &url, EntryId(entry))),
            None => store.credentials_for_url(top_level_site, &url),
        };
        if let Some((entry, credentials)) = found {
            let [username, password] =
                [&credentials.username, &credentials.password].map(|bytes| FfiBytes::from_slice(bytes));
            // SAFETY: The caller gives a callback that takes the context.
            unsafe { on_credentials(context, entry.0.get(), username, password) };
        }
    });
}

/// # Safety
/// `url` must be a valid URL, and `realm` must lend its bytes, for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_authentication_store_entry_for_realm(
    store: &AuthenticationStore,
    top_level_site: &Utf16String,
    url: &RustUrl,
    realm: FfiBytes,
) -> u64 {
    abort_on_panic(|| {
        // SAFETY: The caller lends the URL and the bytes.
        let entry = unsafe { store.entry_for_realm(top_level_site, &url.borrow(), realm.as_slice()) };
        entry.map_or(0, |entry| entry.0.get())
    })
}

/// # Safety
/// `url` must be a valid URL, and `challenged_realm` must lend its bytes, for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_authentication_store_remove_rejected_entry(
    store: &mut AuthenticationStore,
    top_level_site: &Utf16String,
    url: &RustUrl,
    challenged_realm: FfiBytes,
    rejected_entry: u64,
) {
    abort_on_panic(|| {
        if let Some(rejected_entry) = NonZeroU64::new(rejected_entry) {
            // SAFETY: The caller lends the URL and the bytes.
            let (url, challenged_realm) = unsafe { (url.borrow(), challenged_realm.as_slice()) };
            store.remove_rejected_entry(top_level_site, &url, challenged_realm, EntryId(rejected_entry));
        }
    });
}

/// # Safety
/// `url` must be a valid URL, and the others must lend their bytes, for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_authentication_store_set_credentials(
    store: &mut AuthenticationStore,
    top_level_site: &Utf16String,
    url: &RustUrl,
    realm: FfiBytes,
    username: FfiBytes,
    password: FfiBytes,
) -> u64 {
    abort_on_panic(|| {
        // SAFETY: The caller lends the URL and the bytes.
        unsafe {
            let credentials = Credentials {
                username: username.as_slice().to_owned(),
                password: password.as_slice().to_owned(),
            };
            let entry = store.set_credentials(top_level_site, &url.borrow(), realm.as_slice(), credentials);
            entry.0.get()
        }
    })
}

/// The time is in nanoseconds since the Unix epoch.
#[unsafe(no_mangle)]
pub extern "C" fn webview_authentication_store_remove_entries_created_since(
    store: &mut AuthenticationStore,
    nanoseconds: i64,
) {
    abort_on_panic(|| store.remove_entries_created_since(UnixDateTime::from_nanoseconds_since_epoch(nanoseconds)));
}

#[cfg(test)]
mod tests {
    use liburl_rust::url::{BasicParseOptions, basic_parse};

    use super::*;

    #[test]
    fn an_entry_id_of_zero_finds_nothing() {
        unsafe extern "C" fn count(context: *mut c_void, _entry: u64, _username: FfiBytes, _password: FfiBytes) {
            // SAFETY: The context is a counter.
            unsafe { *context.cast::<u32>() += 1 };
        }

        let site = Utf16String::from_utf8("https://example.com");
        let url = basic_parse("https://example.com/", BasicParseOptions::new()).unwrap();
        let mut store = AuthenticationStore::default();
        let credentials = Credentials {
            username: b"user".to_vec(),
            password: b"password".to_vec(),
        };
        let entry = store.set_credentials(&site, &url.as_url_ref(), b"realm", credentials);
        let mut finds = |entry: Option<&u64>| {
            let mut count_of_credentials = 0u32;
            let context = (&raw mut count_of_credentials).cast();
            // SAFETY: The URL and the counter live for the call.
            unsafe {
                webview_authentication_store_look_up(
                    &mut store,
                    &site,
                    &RustUrl::from_url(&url),
                    entry,
                    context,
                    count,
                );
            }
            count_of_credentials == 1
        };
        assert!(finds(None));
        assert!(finds(Some(&entry.0.get())));
        assert!(!finds(Some(&0)));
    }
}
