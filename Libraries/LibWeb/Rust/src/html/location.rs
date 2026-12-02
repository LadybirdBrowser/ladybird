/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The URL steps of the Location interface, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface
//!
//! NB: C++ checks the relevant Document and its origin, and navigates; these steps read and change a copy of the URL.

use core::ffi::c_void;

use ak::Utf16StringUnits;
use liburl_rust::RustUrl;
use liburl_rust::State;
use liburl_rust::Url;

use super::hyperlink::basic_parse_scheme;
use super::hyperlink::dom_string;
use super::hyperlink::dom_string_with_prefix;
use super::hyperlink::scheme_followed_by_colon;
use super::hyperlink::url_input;
use super::hyperlink::without_leading;
use crate::dom::strings::BorrowedString;

/// The members of Location that get or set a part of its url.
#[expect(dead_code, reason = "C++ constructs the variants")]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationMember {
    Protocol,
    Host,
    Hostname,
    Port,
    Pathname,
    Search,
    Hash,
}

/// What the setter steps of a member of Location do after they changed a copy of its url.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationSetterResult {
    /// Return without navigating.
    Return,
    /// Location-object navigate to the copy of the url.
    Navigate,
    /// Throw a "SyntaxError" DOMException.
    SyntaxError,
}

/// Whether `units` is the empty string.
fn is_empty(units: Utf16StringUnits<'_>) -> bool {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.is_empty(),
        Utf16StringUnits::Utf16(units) => units.is_empty(),
    }
}

/// The getter steps of `member`, after the security check, given `url`, the Location object's url.
fn member_of_url(url: &Url, member: LocationMember) -> ak::Utf16String {
    match member {
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-protocol
        // 2. Return this's url's scheme, followed by ":".
        LocationMember::Protocol => scheme_followed_by_colon(url.scheme()),
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
        LocationMember::Host => {
            // 2. Let url be this's url.
            // 3. If url's host is null, return the empty string.
            let Some(host) = url.serialized_host() else {
                return ak::Utf16String::default();
            };

            // 4. If url's port is null, return url's host, serialized.
            let Some(port) = url.port() else {
                return dom_string(host);
            };

            // 5. Return url's host, serialized, followed by ":" and url's port, serialized.
            dom_string(&format!("{host}:{port}"))
        }
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
        // 2. If this's url's host is null, return the empty string.
        // 3. Return this's url's host, serialized.
        LocationMember::Hostname => url.serialized_host().map(dom_string).unwrap_or_default(),
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
        // 2. If this's url's port is null, return the empty string.
        // 3. Return this's url's port, serialized.
        LocationMember::Port => url.port().map(|port| dom_string(&port.to_string())).unwrap_or_default(),
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
        // 2. Return the result of URL path serializing this Location object's url.
        LocationMember::Pathname => dom_string(url.serialize_path()),
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
        // 2. If this's url's query is either null or the empty string, return the empty string.
        // 3. Return "?", followed by this's url's query.
        LocationMember::Search => url
            .query()
            .filter(|query| !query.is_empty())
            .map(|query| dom_string_with_prefix(b'?', query))
            .unwrap_or_default(),
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
        // 2. If this's url's fragment is either null or the empty string, return the empty string.
        // 3. Return "#", followed by this's url's fragment.
        LocationMember::Hash => url
            .fragment()
            .filter(|fragment| !fragment.is_empty())
            .map(|fragment| dom_string_with_prefix(b'#', fragment))
            .unwrap_or_default(),
    }
}

/// The setter steps of `member` given `value`, after the checks of the relevant Document, from the step that lets
/// copyURL be a copy of this's url on, where `copy_url` is that copy.
fn set_member_of_url(copy_url: &mut Url, member: LocationMember, value: BorrowedString) -> LocationSetterResult {
    match member {
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-protocol
        LocationMember::Protocol => {
            // 4. Let possibleFailure be the result of basic URL parsing the given value, followed by ":", with copyURL
            //    as url and scheme start state as state override.
            // 5. If possibleFailure is failure, then throw a "SyntaxError" DOMException.
            if !basic_parse_scheme(copy_url, value.units()) {
                return LocationSetterResult::SyntaxError;
            }

            // 6. If copyURL's scheme is not an HTTP(S) scheme, then terminate these steps.
            if !matches!(copy_url.scheme(), "http" | "https") {
                return LocationSetterResult::Return;
            }
        }
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
        LocationMember::Host | LocationMember::Hostname => {
            // 4. If copyURL has an opaque path, then return.
            if copy_url.has_opaque_path() {
                return LocationSetterResult::Return;
            }

            // 5. Basic URL parse the given value, with copyURL as url and host state (or hostname state) as state
            //    override.
            let state = if member == LocationMember::Host {
                State::Host
            } else {
                State::Hostname
            };
            liburl_rust::basic_parse_with_state_override(url_input(value.units()), copy_url, state, None);
        }
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
        LocationMember::Port => {
            // 4. If copyURL cannot have a username/password/port, then return.
            if copy_url.cannot_have_a_username_or_password_or_port() {
                return LocationSetterResult::Return;
            }

            // 5. If the given value is the empty string, then set copyURL's port to null.
            if is_empty(value.units()) {
                copy_url.set_port(None);
            }
            // 6. Otherwise, basic URL parse the given value, with copyURL as url and port state as state override.
            else {
                liburl_rust::basic_parse_with_state_override(url_input(value.units()), copy_url, State::Port, None);
            }
        }
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
        LocationMember::Pathname => {
            // 4. If copyURL has an opaque path, then return.
            if copy_url.has_opaque_path() {
                return LocationSetterResult::Return;
            }

            // 5. Set copyURL's path to the empty list.
            copy_url.set_path([]);

            // 6. Basic URL parse the given value, with copyURL as url and path start state as state override.
            liburl_rust::basic_parse_with_state_override(url_input(value.units()), copy_url, State::PathStart, None);
        }
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
        LocationMember::Search => {
            // 4. If the given value is the empty string, set copyURL's query to null.
            if is_empty(value.units()) {
                copy_url.set_query(None);
            }
            // 5. Otherwise, run these substeps:
            else {
                // 1. Let input be the given value with a single leading "?" removed, if any.
                let input = without_leading(value.units(), b'?');

                // 2. Set copyURL's query to the empty string.
                copy_url.set_query(Some(""));

                // 3. Basic URL parse input, with null, the relevant Document's document's character encoding, copyURL
                //    as url, and query state as state override.
                liburl_rust::basic_parse_with_state_override(url_input(input), copy_url, State::Query, None);
            }
        }
        // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
        LocationMember::Hash => {
            // 4. Let thisURLFragment be copyURL's fragment if it is non-null; otherwise the empty string.
            let this_url_fragment = String::from(copy_url.fragment().unwrap_or(""));

            // 5. Let input be the given value with a single leading "#" removed, if any.
            let input = without_leading(value.units(), b'#');

            // 6. Set copyURL's fragment to the empty string.
            copy_url.set_fragment(Some(""));

            // 7. Basic URL parse input, with copyURL as url and fragment state as state override.
            liburl_rust::basic_parse_with_state_override(url_input(input), copy_url, State::Fragment, None);

            // 8. If copyURL's fragment is thisURLFragment, then return.
            if copy_url.fragment() == Some(this_url_fragment.as_str()) {
                return LocationSetterResult::Return;
            }
        }
    }

    // Location-object navigate this to copyURL.
    LocationSetterResult::Navigate
}

/// The getter steps of `member` of a Location object whose url is `url`, from the step after the security check on.
///
/// # Safety
///
/// `url` must be a live liburl_rust::RustUrl. The caller adopts the returned string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_location_member(url: *const c_void, member: LocationMember) -> usize {
    // SAFETY: Guaranteed by the caller.
    let url = unsafe { (*url.cast::<RustUrl>()).to_url() };
    member_of_url(&url, member).into_raw()
}

/// The setter steps of `member` of a Location object whose url is `url` given `value`, from the step that lets copyURL
/// be a copy of this's url on, which call `on_url` with `context` and copyURL where they return Navigate.
///
/// # Safety
///
/// `url` must be a live liburl_rust::RustUrl, and `value` the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_location_set_member(
    url: *const c_void,
    member: LocationMember,
    value: usize,
    context: *mut c_void,
    on_url: unsafe extern "C" fn(context: *mut c_void, url: *const c_void),
) -> LocationSetterResult {
    // SAFETY: Guaranteed by the caller.
    let mut copy_url = unsafe { (*url.cast::<RustUrl>()).to_url() };
    // SAFETY: Guaranteed by the caller.
    let value = unsafe { BorrowedString::from_raw(value) };
    let result = set_member_of_url(&mut copy_url, member, value);
    if result == LocationSetterResult::Navigate {
        let copy_url = RustUrl::from_url(&copy_url);
        // SAFETY: The URL lives for the call.
        unsafe { on_url(context, (&raw const copy_url).cast()) };
    }
    result
}
