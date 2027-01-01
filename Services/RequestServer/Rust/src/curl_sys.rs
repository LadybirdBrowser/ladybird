/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The part of libcurl's C interface that the service uses.

#![allow(non_camel_case_types, clippy::upper_case_acronyms)]

use core::ffi::{c_char, c_int, c_long, c_void};

pub type CURL = c_void;
pub type CURLM = c_void;
#[cfg(unix)]
pub type curl_socket_t = c_int;
#[cfg(windows)]
pub type curl_socket_t = usize;
pub type curl_off_t = i64;

#[repr(C)]
pub struct curl_slist {
    pub data: *mut c_char,
    pub next: *mut curl_slist,
}

#[repr(C)]
pub union CURLMsgData {
    pub whatever: *mut c_void,
    pub result: c_int,
}

#[repr(C)]
pub struct CURLMsg {
    pub msg: c_int,
    pub easy_handle: *mut CURL,
    pub data: CURLMsgData,
}

pub type curl_write_callback = unsafe extern "C" fn(*mut c_char, usize, usize, *mut c_void) -> usize;
pub type curl_socket_callback =
    unsafe extern "C" fn(*mut CURL, curl_socket_t, c_int, *mut c_void, *mut c_void) -> c_int;
pub type curl_xferinfo_callback =
    unsafe extern "C" fn(*mut c_void, curl_off_t, curl_off_t, curl_off_t, curl_off_t) -> c_int;
pub type curl_multi_timer_callback = unsafe extern "C" fn(*mut CURLM, c_long, *mut c_void) -> c_int;
pub type curl_ssl_ctx_callback = unsafe extern "C" fn(*mut CURL, *mut c_void, *mut c_void) -> c_int;
pub type curl_closesocket_callback = unsafe extern "C" fn(*mut c_void, curl_socket_t) -> c_int;

/// The start of what libcurl says about itself, which is all of it that the service reads.
#[repr(C)]
pub struct curl_version_info_data {
    pub age: c_int,
    pub version: *const c_char,
    pub version_num: core::ffi::c_uint,
    pub host: *const c_char,
    pub features: c_int,
    pub ssl_version: *const c_char,
}

/// An option of an easy handle, by the type of the value that libcurl reads for it. Only this module can name one, so
/// an option cannot be given a value of another type.
macro_rules! typed_numbers {
    ($($(#[$attribute:meta])* $name:ident),+ $(,)?) => {
        $(
            $(#[$attribute])*
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct $name(c_int);

            impl $name {
                pub fn number(self) -> c_int {
                    self.0
                }
            }
        )+
    };
}

typed_numbers! {
    /// An option that takes a long.
    LongOption,
    /// An option that takes a string, which libcurl copies.
    StringOption,
    /// An option that takes a string list, which libcurl reads for as long as the handle has it.
    ListOption,
    /// An option that takes a `curl_off_t`.
    OffsetOption,
    /// An info that libcurl writes as a long.
    LongInfo,
    StringInfo,
    /// An info that libcurl writes as a `curl_off_t`.
    OffsetInfo,
}

pub const CURLVERSION_NOW: c_int = 11;
pub const CURL_VERSION_LIBZ: c_int = 1 << 3;
pub const CURL_VERSION_HTTPS_PROXY: c_int = 1 << 21;
pub const CURL_VERSION_BROTLI: c_int = 1 << 23;
pub const CURL_VERSION_ZSTD: c_int = 1 << 26;

pub const CURL_GLOBAL_DEFAULT: c_long = 3;

pub const CURLE_OK: c_int = 0;
pub const CURLE_URL_MALFORMAT: c_int = 3;
pub const CURLE_COULDNT_RESOLVE_PROXY: c_int = 5;
pub const CURLE_COULDNT_RESOLVE_HOST: c_int = 6;
pub const CURLE_COULDNT_CONNECT: c_int = 7;
pub const CURLE_PARTIAL_FILE: c_int = 18;
pub const CURLE_BAD_FUNCTION_ARGUMENT: c_int = 43;
pub const CURLE_AGAIN: c_int = 81;
pub const CURLE_OPERATION_TIMEDOUT: c_int = 28;
pub const CURLE_SSL_CONNECT_ERROR: c_int = 35;
pub const CURLE_TOO_MANY_REDIRECTS: c_int = 47;
pub const CURLE_PEER_FAILED_VERIFICATION: c_int = 60;
pub const CURLE_BAD_CONTENT_ENCODING: c_int = 61;
pub const CURLE_SSL_CACERT_BADFILE: c_int = 77;

pub const CURLM_OK: c_int = 0;

pub const CURLOPT_WRITEDATA: c_int = 10001;
pub const CURLOPT_URL: StringOption = StringOption(10002);
pub const CURLOPT_PORT: LongOption = LongOption(3);
pub const CURLOPT_TIMEOUT: LongOption = LongOption(13);
pub const CURLOPT_LOW_SPEED_LIMIT: LongOption = LongOption(19);
pub const CURLOPT_LOW_SPEED_TIME: LongOption = LongOption(20);
pub const CURLOPT_HTTP_VERSION: LongOption = LongOption(84);
pub const CURLOPT_PIPEWAIT: LongOption = LongOption(237);
pub const CURLOPT_WS_OPTIONS: LongOption = LongOption(320);
pub const CURLWS_RAW_MODE: c_long = 1 << 0;
pub const CURLOPT_CONNECT_TO: ListOption = ListOption(10243);
pub const CURLOPT_MAXFILESIZE_LARGE: OffsetOption = OffsetOption(30117);
pub const CURLOPT_PROXY: StringOption = StringOption(10004);
pub const CURLOPT_FRESH_CONNECT: LongOption = LongOption(74);
pub const CURLOPT_FORBID_REUSE: LongOption = LongOption(75);
pub const CURLOPT_POSTFIELDS: c_int = 10015;
pub const CURLOPT_HTTPHEADER: ListOption = ListOption(10023);
pub const CURLOPT_HEADERDATA: c_int = 10029;
pub const CURLOPT_CUSTOMREQUEST: StringOption = StringOption(10036);
pub const CURLOPT_VERBOSE: LongOption = LongOption(41);
pub const CURLOPT_NOPROGRESS: LongOption = LongOption(43);
pub const CURLOPT_NOBODY: LongOption = LongOption(44);
pub const CURLOPT_FOLLOWLOCATION: LongOption = LongOption(52);
pub const CURLOPT_XFERINFODATA: c_int = 10057;
pub const CURLOPT_CAINFO: StringOption = StringOption(10065);
pub const CURLOPT_CONNECTTIMEOUT: LongOption = LongOption(78);
pub const CURLOPT_SSL_VERIFYHOST: LongOption = LongOption(81);
pub const CURLOPT_SSL_CIPHER_LIST: StringOption = StringOption(10083);
pub const CURLOPT_NOSIGNAL: LongOption = LongOption(99);
pub const CURLOPT_ACCEPT_ENCODING: StringOption = StringOption(10102);
pub const CURLOPT_SSL_CTX_DATA: c_int = 10109;
pub const CURLOPT_CLOSESOCKETDATA: c_int = 10209;
pub const CURLOPT_CONNECT_ONLY: LongOption = LongOption(141);
pub const CURLOPT_PROXYHEADER: ListOption = ListOption(10228);
pub const CURLOPT_RESOLVE: ListOption = ListOption(10203);
pub const CURLOPT_PROXY_CAINFO: StringOption = StringOption(10246);
pub const CURLOPT_PROXY_SSLVERSION: LongOption = LongOption(250);
pub const CURL_SSLVERSION_MAX_TLSV1_3: c_long = 7 << 16;
pub const CURLOPT_PROXY_SSL_CIPHER_LIST: StringOption = StringOption(10259);
pub const CURLOPT_SUPPRESS_CONNECT_HEADERS: LongOption = LongOption(265);
pub const CURLOPT_TLS13_CIPHERS: StringOption = StringOption(10276);
pub const CURLOPT_PROXY_TLS13_CIPHERS: StringOption = StringOption(10277);
pub const CURLOPT_DISALLOW_USERNAME_IN_URL: LongOption = LongOption(278);
pub const CURLOPT_USERNAME: StringOption = StringOption(10173);
pub const CURLOPT_PASSWORD: StringOption = StringOption(10174);
pub const CURLOPT_HTTPAUTH: LongOption = LongOption(107);
pub const CURLAUTH_BASIC: c_long = 1;
pub const CURLOPT_PROTOCOLS_STR: StringOption = StringOption(10318);
pub const CURLOPT_REDIR_PROTOCOLS_STR: StringOption = StringOption(10319);
pub const CURLOPT_WRITEFUNCTION: c_int = 20011;
pub const CURLOPT_HEADERFUNCTION: c_int = 20079;
pub const CURLOPT_SSL_CTX_FUNCTION: c_int = 20108;
pub const CURLOPT_CLOSESOCKETFUNCTION: c_int = 20208;
pub const CURLOPT_XFERINFOFUNCTION: c_int = 20219;
// NB: This is no `OffsetOption`, as it says how many bytes libcurl reads through the pointer of `CURLOPT_POSTFIELDS`.
pub const CURLOPT_POSTFIELDSIZE_LARGE: c_int = 30120;

pub const CURLOPT_SSL_OPTIONS: LongOption = LongOption(216);
pub const CURLOPT_SSL_ENABLE_ALPN: LongOption = LongOption(226);
pub const CURLSSLOPT_NATIVE_CA: c_long = 1 << 4;

pub const CURLINFO_ACTIVESOCKET: c_int = 0x50_002c;
pub const CURLINFO_RESPONSE_CODE: LongInfo = LongInfo(0x20_0002);
pub const CURLINFO_PRIMARY_IP: StringInfo = StringInfo(0x10_0020);
pub const CURLINFO_HTTP_VERSION: LongInfo = LongInfo(0x20_002e);
pub const CURLINFO_SIZE_UPLOAD_T: OffsetInfo = OffsetInfo(0x60_0007);
pub const CURLINFO_SIZE_DOWNLOAD_T: OffsetInfo = OffsetInfo(0x60_0008);
pub const CURLINFO_SPEED_DOWNLOAD_T: OffsetInfo = OffsetInfo(0x60_0009);
pub const CURLINFO_TOTAL_TIME_T: OffsetInfo = OffsetInfo(0x60_0032);
pub const CURLINFO_NAMELOOKUP_TIME_T: OffsetInfo = OffsetInfo(0x60_0033);
pub const CURLINFO_CONNECT_TIME_T: OffsetInfo = OffsetInfo(0x60_0034);
pub const CURLINFO_PRETRANSFER_TIME_T: OffsetInfo = OffsetInfo(0x60_0035);
pub const CURLINFO_STARTTRANSFER_TIME_T: OffsetInfo = OffsetInfo(0x60_0036);
pub const CURLINFO_APPCONNECT_TIME_T: OffsetInfo = OffsetInfo(0x60_0038);
pub const CURLINFO_CONN_ID: OffsetInfo = OffsetInfo(0x60_0040);
pub const CURLINFO_QUEUE_TIME_T: OffsetInfo = OffsetInfo(0x60_0041);
pub const CURLINFO_POSTTRANSFER_TIME_T: OffsetInfo = OffsetInfo(0x60_0043);

/// Makes a transfer connect and then leave its connection to the transfers after it.
///
/// NB: This comes from reuse-preconnected-connections.patch, so a curl without that patch refuses it. The number is far
///     from curl's own values, so that a later curl does not take it for something else.
pub const CURL_CONNECT_ONLY_REUSABLE: c_long = 0x4c42;

pub const CURL_HTTP_VERSION_1_0: c_long = 1;
pub const CURL_HTTP_VERSION_1_1: c_long = 2;
pub const CURL_HTTP_VERSION_2_0: c_long = 3;
pub const CURL_HTTP_VERSION_2TLS: c_long = 4;
pub const CURL_HTTP_VERSION_3: c_long = 30;
pub const CURL_HTTP_VERSION_3ONLY: c_long = 31;

pub const CURLMOPT_SOCKETFUNCTION: c_int = 20001;
pub const CURLMOPT_SOCKETDATA: c_int = 10002;
pub const CURLMOPT_TIMERFUNCTION: c_int = 20004;
pub const CURLMOPT_TIMERDATA: c_int = 10005;
pub const CURLMOPT_MAX_HOST_CONNECTIONS: c_int = 7;

pub const CURL_POLL_IN: c_int = 1;
pub const CURL_POLL_OUT: c_int = 2;
pub const CURL_POLL_INOUT: c_int = 3;

#[cfg(unix)]
pub const CURL_SOCKET_BAD: curl_socket_t = -1;
#[cfg(windows)]
pub const CURL_SOCKET_BAD: curl_socket_t = !0;
pub const CURL_SOCKET_TIMEOUT: curl_socket_t = CURL_SOCKET_BAD;
pub const CURL_CSELECT_IN: c_int = 1;
pub const CURL_CSELECT_OUT: c_int = 2;
pub const CURL_CSELECT_ERR: c_int = 4;

pub const CURLMSG_DONE: c_int = 1;

pub const CURLPAUSE_CONT: c_int = 0;
pub const CURL_WRITEFUNC_PAUSE: usize = 0x1000_0001;
pub const CURL_WRITEFUNC_ERROR: usize = 0xFFFF_FFFF;

unsafe extern "C" {
    pub fn curl_global_init(flags: c_long) -> c_int;
    pub fn curl_version_info(age: c_int) -> *const curl_version_info_data;

    pub fn curl_easy_init() -> *mut CURL;
    pub fn curl_easy_cleanup(handle: *mut CURL);
    pub fn curl_easy_setopt(handle: *mut CURL, option: c_int, ...) -> c_int;
    pub fn curl_easy_getinfo(handle: *mut CURL, info: c_int, ...) -> c_int;
    pub fn curl_easy_pause(handle: *mut CURL, bitmask: c_int) -> c_int;
    pub fn curl_easy_strerror(code: c_int) -> *const c_char;
    pub fn curl_easy_recv(handle: *mut CURL, buffer: *mut c_void, buffer_length: usize, received: *mut usize) -> c_int;
    pub fn curl_easy_send(handle: *mut CURL, buffer: *const c_void, buffer_length: usize, sent: *mut usize) -> c_int;

    pub fn curl_slist_append(list: *mut curl_slist, string: *const c_char) -> *mut curl_slist;
    pub fn curl_slist_free_all(list: *mut curl_slist);

    pub fn curl_multi_init() -> *mut CURLM;
    pub fn curl_multi_cleanup(multi: *mut CURLM) -> c_int;
    pub fn curl_multi_setopt(multi: *mut CURLM, option: c_int, ...) -> c_int;
    pub fn curl_multi_add_handle(multi: *mut CURLM, easy: *mut CURL) -> c_int;
    pub fn curl_multi_remove_handle(multi: *mut CURLM, easy: *mut CURL) -> c_int;
    pub fn curl_multi_socket_action(
        multi: *mut CURLM,
        socket: curl_socket_t,
        event_bitmask: c_int,
        running_handles: *mut c_int,
    ) -> c_int;
    pub fn curl_multi_info_read(multi: *mut CURLM, messages_in_queue: *mut c_int) -> *mut CURLMsg;
}
