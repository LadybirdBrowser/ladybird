/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Span;
use libsnapshot_rust::field::SavedBytes;
use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};

unsafe extern "C" {
    /// Returns a reference to a new fetch timing info with the start time, which the caller takes over.
    fn web_fetch_timing_info_create(start_time: f64) -> *mut c_void;
    fn web_fetch_timing_info_read(timing_info: *mut c_void, values: *mut FetchTimingInfo);
    fn web_fetch_timing_info_restore(
        timing_info: *mut c_void,
        values: *const FetchTimingInfo,
        alpn_negotiated_protocol: Span<'_, u8>,
    );
    fn web_fetch_timing_info_append_server_timing_header(timing_info: *mut c_void, header: Span<'_, u8>);
    fn web_fetch_timing_info_alpn_negotiated_protocol(
        timing_info: *mut c_void,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, Span<'_, u8>),
    );
    fn web_fetch_timing_info_for_each_server_timing_header(
        timing_info: *mut c_void,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, Span<'_, u8>),
    );
    fn web_fetch_timing_info_unref(timing_info: *mut c_void);
}

/// https://fetch.spec.whatwg.org/#connection-timing-info
#[derive(Clone, Copy, Default, Snapshot)]
#[repr(C)]
pub(crate) struct ConnectionTimingInfo {
    #[snapshot("domain lookup start time")]
    pub(crate) domain_lookup_start_time: f64,
    #[snapshot("domain lookup end time")]
    pub(crate) domain_lookup_end_time: f64,
    #[snapshot("connection start time")]
    pub(crate) connection_start_time: f64,
    #[snapshot("connection end time")]
    pub(crate) connection_end_time: f64,
    #[snapshot("secure connection start time")]
    pub(crate) secure_connection_start_time: f64,
}

/// https://fetch.spec.whatwg.org/#fetch-timing-info
#[derive(Clone, Copy, Default, Snapshot)]
#[repr(C)]
pub(crate) struct FetchTimingInfo {
    #[snapshot("start time")]
    pub(crate) start_time: f64,
    #[snapshot("redirect start time")]
    pub(crate) redirect_start_time: f64,
    #[snapshot("redirect end time")]
    pub(crate) redirect_end_time: f64,
    #[snapshot("post-redirect start time")]
    pub(crate) post_redirect_start_time: f64,
    #[snapshot("final service worker start time")]
    pub(crate) final_service_worker_start_time: f64,
    #[snapshot("final network-request start time")]
    pub(crate) final_network_request_start_time: f64,
    #[snapshot("first interim network-response start time")]
    pub(crate) first_interim_network_response_start_time: f64,
    #[snapshot("final network-response start time")]
    pub(crate) final_network_response_start_time: f64,
    #[snapshot("end time")]
    pub(crate) end_time: f64,
    #[snapshot("final connection timing info")]
    final_connection_timing_info: ConnectionTimingInfo,
    #[snapshot("has final connection timing info")]
    has_final_connection_timing_info: bool,
    #[snapshot("render-blocking")]
    pub(crate) render_blocking: bool,
}

impl FetchTimingInfo {
    pub(crate) fn final_connection_timing_info(&self) -> Option<ConnectionTimingInfo> {
        self.has_final_connection_timing_info
            .then_some(self.final_connection_timing_info)
    }
}

/// What the file of a page has of a fetch timing info.
#[derive(Snapshot)]
pub(crate) struct SavedFetchTimingInfo {
    #[snapshot("values")]
    values: FetchTimingInfo,
    #[snapshot("ALPN negotiated protocol")]
    alpn_negotiated_protocol: SavedBytes,
    #[snapshot("server-timing headers")]
    server_timing_headers: Vec<SavedBytes>,
}

/// https://fetch.spec.whatwg.org/#fetch-timing-info
pub(crate) struct CppFetchTimingInfo(NonNull<c_void>);

impl CppFetchTimingInfo {
    /// A new fetch timing info whose start time is `start_time`.
    pub(crate) fn with_start_time(start_time: f64) -> Self {
        // SAFETY: LibWeb hands over a reference to the timing info.
        unsafe { Self::adopt(web_fetch_timing_info_create(start_time)) }
    }

    /// # Safety
    ///
    /// `timing_info` must be a fetch timing info that LibWeb hands over a reference to.
    pub(crate) unsafe fn adopt(timing_info: *mut c_void) -> Self {
        Self(NonNull::new(timing_info).expect("LibWeb hands over a fetch timing info"))
    }

    pub(crate) fn read(&self) -> FetchTimingInfo {
        let mut values = FetchTimingInfo::default();
        // SAFETY: This holds a reference to the timing info, and LibWeb writes its values.
        unsafe { web_fetch_timing_info_read(self.0.as_ptr(), &raw mut values) };
        values
    }

    /// https://fetch.spec.whatwg.org/#connection-timing-info-alpn-negotiated-protocol
    pub(crate) fn alpn_negotiated_protocol(&self) -> Vec<u8> {
        unsafe extern "C" fn copy(context: *mut c_void, protocol: Span<'_, u8>) {
            // SAFETY: The context is the protocol below, and LibWeb lends the bytes for the call.
            *unsafe { &mut *context.cast::<Vec<u8>>() } = protocol.as_slice().to_vec();
        }
        let mut protocol = Vec::new();
        // SAFETY: This holds a reference to the timing info, and the protocol outlives the call.
        unsafe { web_fetch_timing_info_alpn_negotiated_protocol(self.0.as_ptr(), (&raw mut protocol).cast(), copy) };
        protocol
    }

    /// https://fetch.spec.whatwg.org/#fetch-timing-info-server-timing-headers
    pub(crate) fn server_timing_headers(&self) -> Vec<Vec<u8>> {
        unsafe extern "C" fn append(context: *mut c_void, header: Span<'_, u8>) {
            // SAFETY: The context is the list below, and LibWeb lends the header for the call.
            unsafe { &mut *context.cast::<Vec<Vec<u8>>>() }.push(header.as_slice().to_vec());
        }
        let mut headers = Vec::new();
        // SAFETY: This holds a reference to the timing info, and the list outlives the call.
        unsafe {
            web_fetch_timing_info_for_each_server_timing_header(self.0.as_ptr(), (&raw mut headers).cast(), append);
        };
        headers
    }
}

impl StandsFor<CppFetchTimingInfo> for SavedFetchTimingInfo {
    fn of(timing_info: &CppFetchTimingInfo, _: &mut Writer<'_>) -> Self {
        Self {
            values: timing_info.read(),
            alpn_negotiated_protocol: SavedBytes(timing_info.alpn_negotiated_protocol()),
            server_timing_headers: timing_info
                .server_timing_headers()
                .into_iter()
                .map(SavedBytes)
                .collect(),
        }
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<CppFetchTimingInfo, Refusal> {
        let timing_info = CppFetchTimingInfo::with_start_time(self.values.start_time);
        let protocol = Span::new(&self.alpn_negotiated_protocol.0);
        // SAFETY: This holds the only reference to the timing info, and LibWeb copies what it is given.
        unsafe {
            web_fetch_timing_info_restore(timing_info.0.as_ptr(), &raw const self.values, protocol);
            for SavedBytes(header) in &self.server_timing_headers {
                web_fetch_timing_info_append_server_timing_header(timing_info.0.as_ptr(), Span::new(header));
            }
        }
        Ok(timing_info)
    }
}

impl Drop for CppFetchTimingInfo {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to the timing info, which it lets go of.
        unsafe { web_fetch_timing_info_unref(self.0.as_ptr()) };
    }
}
