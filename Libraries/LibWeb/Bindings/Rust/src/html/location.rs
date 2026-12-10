/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Location, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface

use core::ffi::c_void;
use core::ptr::null_mut;

use ak::Utf16String;
use libjs_rust::api::Value;
use libweb_rust::dom::bindings::HookException;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::hook_exception;
use crate::bindings::interface::{cell_from_abi, wrap};
use crate::bindings::location::LocationReceiver;
use crate::bindings::world::BrandedCallContext;
use crate::html::cross_origin::perform_a_cross_origin_location_security_check;
use crate::html::dom_string_list::DOMStringList;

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

/// What the C++ steps of a member did.
const LOCATION_STEPS_COMPLETED: u8 = 0;
const LOCATION_STEPS_THREW: u8 = 1;
const LOCATION_STEPS_NEED_CROSS_ORIGIN_SECURITY_CHECK: u8 = 2;

unsafe extern "C" {
    fn web_html_location_string(
        exception: *mut HookException,
        location: *mut c_void,
        security_check_deferred: bool,
        which: LocationString,
        result: *mut usize,
    ) -> u8;
    fn web_html_location_steps(
        exception: *mut HookException,
        location: *mut c_void,
        security_check_deferred: bool,
        which: LocationSteps,
        value: usize,
    ) -> u8;
    fn web_html_location_ancestor_origins(
        exception: *mut HookException,
        location: *mut c_void,
        security_check_deferred: bool,
        result: *mut *mut c_void,
    ) -> u8;
}

/// Runs the C++ steps of a member, which start the security check if it was deferred to them, and performs the rest of
/// the check if the Location is not same origin-domain with the current settings object, before running them again.
#[inline(always)]
fn run_steps(
    this: &LocationReceiver,
    cx: &BrandedCallContext<'_>,
    mut steps: impl FnMut(*mut HookException, *mut c_void, bool) -> u8,
) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    let location = this.wrappable();
    let mut result = steps(&raw mut exception, location, this.deferred_security_check().is_some());
    if result == LOCATION_STEPS_NEED_CROSS_ORIGIN_SECURITY_CHECK {
        let (identifier, check_type) = this
            .deferred_security_check()
            .expect("only a deferred security check is left to the steps");
        perform_a_cross_origin_location_security_check(cx.vm(), identifier, check_type)?;
        result = steps(&raw mut exception, location, false);
    }
    match result {
        LOCATION_STEPS_COMPLETED => Ok(()),
        LOCATION_STEPS_THREW => Err(hook_exception(cx.vm(), &mut exception)),
        _ => unreachable!("LibWeb returns what the steps did"),
    }
}

fn string(this: &LocationReceiver, cx: &BrandedCallContext<'_>, which: LocationString) -> WebIdlResult<UsvString> {
    let mut result = 0;
    run_steps(this, cx, |exception, location, security_check_deferred| {
        // SAFETY: The slot holds no exception, the Location is live, and LibWeb writes an owned string when the steps
        //         complete.
        unsafe { web_html_location_string(exception, location, security_check_deferred, which, &raw mut result) }
    })?;
    // NB: Every string of a Location is the serialization of a URL, or of a part or the origin of one, which is ASCII.
    // SAFETY: LibWeb wrote an owned string.
    Ok(UsvString::from_ascii_string(unsafe {
        Utf16String::from_raw_owned(result)
    }))
}

fn steps(
    this: &LocationReceiver,
    cx: &BrandedCallContext<'_>,
    which: LocationSteps,
    value: Option<&UsvString>,
) -> WebIdlResult<()> {
    let value = value.map_or(0, |value| value.as_utf16_string().raw_identity());
    run_steps(this, cx, |exception, location, security_check_deferred| {
        // SAFETY: The slot holds no exception, the Location is live, and the string is lent for the call.
        unsafe { web_html_location_steps(exception, location, security_check_deferred, which, value) }
    })
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-href
pub(crate) fn href(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Href)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-href
pub(crate) fn set_href(this: &LocationReceiver, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetHref, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-origin
pub(crate) fn origin(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Origin)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-protocol
pub(crate) fn protocol(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Protocol)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-protocol
pub(crate) fn set_protocol(this: &LocationReceiver, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetProtocol, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
pub(crate) fn host(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Host)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
pub(crate) fn set_host(this: &LocationReceiver, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetHost, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
pub(crate) fn hostname(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Hostname)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
pub(crate) fn set_hostname(this: &LocationReceiver, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetHostname, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
pub(crate) fn port(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Port)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
pub(crate) fn set_port(this: &LocationReceiver, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetPort, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
pub(crate) fn pathname(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Pathname)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
pub(crate) fn set_pathname(this: &LocationReceiver, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetPathname, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
pub(crate) fn search(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Search)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
pub(crate) fn set_search(this: &LocationReceiver, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetSearch, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
pub(crate) fn hash(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    string(this, cx, LocationString::Hash)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
pub(crate) fn set_hash(this: &LocationReceiver, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::SetHash, Some(&value))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-ancestororigins
pub(crate) fn ancestor_origins(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    let mut result = null_mut();
    run_steps(this, cx, |exception, location, security_check_deferred| {
        // SAFETY: The slot holds no exception, the Location is live, and LibWeb writes the DOMStringList when the steps
        //         complete.
        unsafe { web_html_location_ancestor_origins(exception, location, security_check_deferred, &raw mut result) }
    })?;
    // SAFETY: LibWeb wrote the live cell of the DOMStringList.
    let list = unsafe { cell_from_abi::<DOMStringList>(result) };
    Ok(Value::from_object(wrap(cx, list)))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-assign
pub(crate) fn assign(this: &LocationReceiver, cx: &BrandedCallContext<'_>, url: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::Assign, Some(&url))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-replace
pub(crate) fn replace(this: &LocationReceiver, cx: &BrandedCallContext<'_>, url: UsvString) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::Replace, Some(&url))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-reload
pub(crate) fn reload(this: &LocationReceiver, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, cx, LocationSteps::Reload, None)
}
