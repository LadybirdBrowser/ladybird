/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Order startup notifications around the UI's first windows and their initial navigations.

use crate::connection::Service;
use crate::ipc_types::hub_client::messages::AppDisplayOpensslMismatch;
use crate::rust_panic::abort_on_panic;
use ak::Span;
use libipc_rust::wire::Utf8String;
use std::cell::RefCell;

unsafe extern "C" {
    pub fn hub_notify_webdriver_window_created(handle: Span<'_, u8>);
    pub fn hub_send_extension_actions_and_shortcuts();
}

#[derive(Default)]
struct Pending {
    windows: Vec<Vec<u8>>,
    openssl_mismatch: Option<AppDisplayOpensslMismatch>,
}

pub(crate) struct UiStartup {
    pending: RefCell<Option<Pending>>,
}

impl Default for UiStartup {
    fn default() -> Self {
        Self {
            pending: RefCell::new(Some(Pending::default())),
        }
    }
}

impl UiStartup {
    // WebDriver can navigate as soon as it learns of a window. Wait until the UI has asked for the
    // initial page or the initial navigation could replace the one WebDriver requested.
    fn defer_window(&self, handle: &[u8]) -> bool {
        let mut pending = self.pending.borrow_mut();
        let Some(pending) = pending.as_mut() else {
            return false;
        };
        pending.windows.push(handle.to_vec());
        true
    }

    // A window can close before the UI finishes opening its startup tabs. WebDriver should see
    // neither notification for it, or it could choose a closed window as the current one.
    fn cancel_deferred_window(&self, handle: &[u8]) -> bool {
        let mut pending = self.pending.borrow_mut();
        let Some(pending) = pending.as_mut() else {
            return false;
        };
        let Some(index) = pending.windows.iter().position(|window| window == handle) else {
            return false;
        };
        pending.windows.remove(index);
        true
    }

    fn defer_mismatch(&self, mismatch: AppDisplayOpensslMismatch) -> Option<AppDisplayOpensslMismatch> {
        if let Some(pending) = self.pending.borrow_mut().as_mut() {
            pending.openssl_mismatch = Some(mismatch);
            return None;
        }
        Some(mismatch)
    }

    fn did_start(&self) -> Pending {
        // Publishing a window can call back into the browser. Mark the UI ready first.
        self.pending.take().unwrap_or_default()
    }
}

impl Service {
    pub(crate) fn ui_did_start(&self) {
        let pending = self.ui_startup.did_start();
        for handle in pending.windows {
            // SAFETY: Each handle is copied from the application and lent for this call.
            unsafe { hub_notify_webdriver_window_created(Span::new(&handle)) };
        }
        if let Some(mismatch) = pending.openssl_mismatch {
            self.post(mismatch);
        }
        // SAFETY: The UI connection is live and the application runs on this thread.
        unsafe { hub_send_extension_actions_and_shortcuts() };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_defer_webdriver_window(service: &Service, handle: Span<'_, u8>) -> bool {
    abort_on_panic(|| service.ui_startup.defer_window(handle.as_slice()))
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_cancel_deferred_webdriver_window(service: &Service, handle: Span<'_, u8>) -> bool {
    abort_on_panic(|| service.ui_startup.cancel_deferred_window(handle.as_slice()))
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_ui_ready(service: &Service) -> bool {
    abort_on_panic(|| service.ui_startup.pending.borrow().is_none())
}

#[unsafe(no_mangle)]
pub extern "C" fn hub_display_openssl_mismatch(service: &Service, curl: Span<'_, u8>, linked: Span<'_, u8>) {
    abort_on_panic(|| {
        let mismatch = AppDisplayOpensslMismatch {
            curl_openssl_version: Utf8String::from_bytes(curl.as_slice().to_vec())
                .expect("Invalid curl OpenSSL version"),
            linked_openssl_version: Utf8String::from_bytes(linked.as_slice().to_vec())
                .expect("Invalid linked OpenSSL version"),
        };
        if let Some(message) = service.ui_startup.defer_mismatch(mismatch) {
            service.post(message);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_closed_during_startup_is_never_announced_to_webdriver() {
        let startup = UiStartup::default();
        assert!(startup.defer_window(b"first"));
        assert!(startup.defer_window(b"second"));
        assert!(startup.defer_window(b"third"));
        assert!(startup.cancel_deferred_window(b"first"));
        assert!(!startup.cancel_deferred_window(b"unknown"));
        assert_eq!(startup.did_start().windows, [b"second".as_slice(), b"third"]);
        assert!(!startup.cancel_deferred_window(b"second"));
    }

    #[test]
    fn startup_preserves_window_order_and_only_the_latest_openssl_notice() {
        let startup = UiStartup::default();
        let notice = |version: &str| AppDisplayOpensslMismatch {
            curl_openssl_version: version.into(),
            linked_openssl_version: "3.6.1".into(),
        };
        assert!(startup.defer_window(b"one"));
        assert!(startup.defer_mismatch(notice("3.5.0")).is_none());
        assert!(startup.defer_window(b"two"));
        assert!(startup.defer_mismatch(notice("3.5.1")).is_none());

        let pending = startup.did_start();
        assert_eq!(pending.windows, [b"one", b"two"]);
        assert_eq!(
            pending.openssl_mismatch.unwrap().curl_openssl_version.as_bytes(),
            b"3.5.1"
        );
        assert!(startup.did_start().windows.is_empty());
        assert!(!startup.defer_window(b"three"));
        assert!(startup.defer_mismatch(notice("3.5.2")).is_some());
    }
}
