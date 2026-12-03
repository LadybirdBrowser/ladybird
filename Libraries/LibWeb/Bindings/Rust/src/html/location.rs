/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Location, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{RawNativeFunctionResult, Value};

use crate::bindings::conversions::UsvString;
use crate::bindings::location::LocationReceiver;
use crate::bindings::{CallContext, WebIdlResult};

/// The strings of a Location that web_html_location_string() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum LocationString {
    Href = 0,
    Origin = 1,
    Protocol = 2,
    Host = 3,
    Hostname = 4,
    Port = 5,
    Pathname = 6,
    Search = 7,
    Hash = 8,
}

/// The steps of a Location that web_html_location_steps() runs.
#[derive(Clone, Copy)]
#[repr(u8)]
enum LocationSteps {
    SetHref = 0,
    SetProtocol = 1,
    SetHost = 2,
    SetHostname = 3,
    SetPort = 4,
    SetPathname = 5,
    SetSearch = 6,
    SetHash = 7,
    Assign = 8,
    Replace = 9,
    Reload = 10,
}

unsafe extern "C" {
    fn web_html_location_string(
        wrapper: *mut c_void,
        realm: *mut c_void,
        identifier: ak::Span<u8>,
        check_type: u8,
        which: LocationString,
        result: *mut usize,
    ) -> RawNativeFunctionResult;
    fn web_html_location_steps(
        wrapper: *mut c_void,
        realm: *mut c_void,
        identifier: ak::Span<u8>,
        check_type: u8,
        which: LocationSteps,
        value: usize,
    ) -> RawNativeFunctionResult;
    fn web_html_location_ancestor_origins(
        wrapper: *mut c_void,
        realm: *mut c_void,
        identifier: ak::Span<u8>,
        check_type: u8,
    ) -> RawNativeFunctionResult;
}

fn string(this: &LocationReceiver, cx: &CallContext, which: LocationString) -> WebIdlResult<UsvString> {
    let (wrapper, identifier, check_type) = this.to_abi();
    let mut result = 0;
    // SAFETY: The wrapper and the realm are live, the identifier is lent for the call, and LibWeb writes an owned string
    //         when the call completes normally.
    let completion = unsafe {
        web_html_location_string(
            wrapper,
            cx.realm().as_ptr().cast(),
            identifier,
            check_type,
            which,
            &raw mut result,
        )
    };
    completion.into_completion()?;
    // NB: Every string of a Location is the serialization of a URL, or of a part or the origin of one, which is ASCII.
    // SAFETY: LibWeb wrote an owned string.
    Ok(UsvString::from_ascii_string(unsafe {
        Utf16String::from_raw_owned(result)
    }))
}

fn steps(
    this: &LocationReceiver,
    cx: &CallContext,
    which: LocationSteps,
    value: Option<&UsvString>,
) -> WebIdlResult<()> {
    let (wrapper, identifier, check_type) = this.to_abi();
    let value = value.map_or(0, |value| value.as_utf16_string().raw_identity());
    // SAFETY: The wrapper and the realm are live, and the identifier and the string are lent for the call.
    let completion = unsafe {
        web_html_location_steps(
            wrapper,
            cx.realm().as_ptr().cast(),
            identifier,
            check_type,
            which,
            value,
        )
    };
    completion.into_completion()?;
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-href
pub(crate) fn href(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Href)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-href
pub(crate) fn set_href(this: &LocationReceiver, cx: &mut CallContext, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetHref, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-origin
pub(crate) fn origin(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Origin)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-protocol
pub(crate) fn protocol(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Protocol)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-protocol
pub(crate) fn set_protocol(this: &LocationReceiver, cx: &mut CallContext, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetProtocol, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
pub(crate) fn host(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Host)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
pub(crate) fn set_host(this: &LocationReceiver, cx: &mut CallContext, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetHost, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
pub(crate) fn hostname(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Hostname)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
pub(crate) fn set_hostname(this: &LocationReceiver, cx: &mut CallContext, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetHostname, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
pub(crate) fn port(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Port)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
pub(crate) fn set_port(this: &LocationReceiver, cx: &mut CallContext, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetPort, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
pub(crate) fn pathname(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Pathname)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
pub(crate) fn set_pathname(this: &LocationReceiver, cx: &mut CallContext, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetPathname, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
pub(crate) fn search(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Search)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
pub(crate) fn set_search(this: &LocationReceiver, cx: &mut CallContext, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetSearch, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
pub(crate) fn hash(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Hash)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
pub(crate) fn set_hash(this: &LocationReceiver, cx: &mut CallContext, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetHash, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-ancestororigins
pub(crate) fn ancestor_origins(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<Value> {
    let (wrapper, identifier, check_type) = this.to_abi();
    // SAFETY: The wrapper and the realm are live, and the identifier is lent for the call.
    let completion =
        unsafe { web_html_location_ancestor_origins(wrapper, cx.realm().as_ptr().cast(), identifier, check_type) };
    Ok(completion.into_completion()?)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-assign
pub(crate) fn assign(this: &LocationReceiver, cx: &mut CallContext, url: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::Assign, Some(&url))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-replace
pub(crate) fn replace(this: &LocationReceiver, cx: &mut CallContext, url: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::Replace, Some(&url))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-reload
pub(crate) fn reload(this: &LocationReceiver, cx: &mut CallContext) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::Reload, None)
}
