/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cross-origin abstract operations of Window and Location objects,
//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#cross-origin-objects, that the bindings run. The
//! objects themselves, and the internal methods that use the other operations, stay in LibWeb's C++ code.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{ThrowCompletionOr, Value, Vm};

use crate::bindings::Exception;
use crate::bindings::interface::SecurityCheckType;

unsafe extern "C" {
    /// What kind of platform object the object is, as the security check sees it: 1 for a Location object and 2 for a
    /// Window object (or the WindowProxy object of one) that is not same origin-domain with the current settings
    /// object, and 0 for any other object.
    fn web_html_cross_origin_platform_object_kind(object: *mut c_void) -> u8;
}

const CROSS_ORIGIN_LOCATION: u8 = 1;
const CROSS_ORIGIN_WINDOW: u8 = 2;

/// An entry of CrossOriginProperties(O), whose [[NeedsGet]] and [[NeedsSet]] are either both present or both absent.
struct CrossOriginProperty {
    property: &'static str,
    needs_get: Option<bool>,
    needs_set: Option<bool>,
}

impl CrossOriginProperty {
    const fn method(property: &'static str) -> Self {
        Self {
            property,
            needs_get: None,
            needs_set: None,
        }
    }

    const fn attribute(property: &'static str, needs_get: bool, needs_set: bool) -> Self {
        Self {
            property,
            needs_get: Some(needs_get),
            needs_set: Some(needs_set),
        }
    }
}

// 7.2.3.1 CrossOriginProperties ( O ), https://html.spec.whatwg.org/multipage/browsers.html#crossoriginproperties-(-o-)
// 1. Assert: O is a Location or Window object.
// 2. If O is a Location object, then return « { [[Property]]: "href", [[NeedsGet]]: false, [[NeedsSet]]: true },
//    { [[Property]]: "replace" } ».
const LOCATION_CROSS_ORIGIN_PROPERTIES: [CrossOriginProperty; 2] = [
    CrossOriginProperty::attribute("href", false, true),
    CrossOriginProperty::method("replace"),
];

// 3. Return « { [[Property]]: "window", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]: "self",
//    [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]: "location", [[NeedsGet]]: true, [[NeedsSet]]: true },
//    { [[Property]]: "close" }, { [[Property]]: "closed", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]:
//    "focus" }, { [[Property]]: "blur" }, { [[Property]]: "frames", [[NeedsGet]]: true, [[NeedsSet]]: false },
//    { [[Property]]: "length", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]: "top", [[NeedsGet]]: true,
//    [[NeedsSet]]: false }, { [[Property]]: "opener", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]:
//    "parent", [[NeedsGet]]: true, [[NeedsSet]]: false }, { [[Property]]: "postMessage" } ».
const WINDOW_CROSS_ORIGIN_PROPERTIES: [CrossOriginProperty; 13] = [
    CrossOriginProperty::attribute("window", true, false),
    CrossOriginProperty::attribute("self", true, false),
    CrossOriginProperty::attribute("location", true, true),
    CrossOriginProperty::method("close"),
    CrossOriginProperty::attribute("closed", true, false),
    CrossOriginProperty::method("focus"),
    CrossOriginProperty::method("blur"),
    CrossOriginProperty::attribute("frames", true, false),
    CrossOriginProperty::attribute("length", true, false),
    CrossOriginProperty::attribute("top", true, false),
    CrossOriginProperty::attribute("opener", true, false),
    CrossOriginProperty::attribute("parent", true, false),
    CrossOriginProperty::method("postMessage"),
];

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#integration-with-idl
pub(crate) fn perform_a_security_check(
    vm: &Vm,
    platform_object: Value,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<()> {
    // 1. If platformObject is not a Window or Location object, then return.
    if !platform_object.is_object() {
        return Ok(());
    }

    // NB: Steps 2 and 3 can only throw if platformObject is not same origin-domain with the current settings object, so
    //     check that first to avoid computing CrossOriginProperties(platformObject) for same-origin access.
    // SAFETY: The object is live.
    let properties: &[CrossOriginProperty] =
        match unsafe { web_html_cross_origin_platform_object_kind(platform_object.as_object().as_ptr().cast()) } {
            CROSS_ORIGIN_LOCATION => &LOCATION_CROSS_ORIGIN_PROPERTIES,
            CROSS_ORIGIN_WINDOW => &WINDOW_CROSS_ORIGIN_PROPERTIES,
            _ => return Ok(()),
        };
    perform_a_cross_origin_security_check(vm, properties, identifier, check_type)
}

/// Steps 2 and 3 of performing a security check on a platform object that is not same origin-domain with the current
/// settings object, given CrossOriginProperties(platformObject).
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#integration-with-idl
fn perform_a_cross_origin_security_check(
    vm: &Vm,
    properties: &[CrossOriginProperty],
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<()> {
    // 2. For each e of CrossOriginProperties(platformObject):
    for entry in properties {
        // 1. If SameValue(e.[[Property]], identifier) is true:
        if entry.property != identifier {
            continue;
        }

        match check_type {
            // 1. If type is "method" and e has neither [[NeedsGetter]] nor [[NeedsSetter]], then return.
            SecurityCheckType::Method if entry.needs_get.is_none() && entry.needs_set.is_none() => return Ok(()),
            // 2. Otherwise, if type is "getter" and e.[[NeedsGetter]] is true, then return.
            SecurityCheckType::Getter if entry.needs_get == Some(true) => return Ok(()),
            // 3. Otherwise, if type is "setter" and e.[[NeedsSetter]] is true, then return.
            SecurityCheckType::Setter if entry.needs_set == Some(true) => return Ok(()),
            _ => {}
        }
    }

    // 3. If IsPlatformObjectSameOrigin(platformObject) is false, then throw a "SecurityError" DOMException.
    let message = Utf16String::from_utf8(&format!("Can't access property '{identifier}' on cross-origin object"));
    Err(Exception::Dom("SecurityError", message).throw_in_current_realm(vm))
}

/// The steps of performing a security check on a Location object that is not same origin-domain with the current
/// settings object, for C++, with the identifier, which is ASCII, and the HTML::SecurityCheckType. Writes the
/// SecurityError if this returns false.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_perform_a_cross_origin_location_security_check(
    vm: &Vm,
    identifier: ak::Span<'_, u8>,
    check_type: u8,
    error: &mut u64,
) -> bool {
    let identifier = core::str::from_utf8(identifier.as_slice()).expect("the identifier of a member is ASCII");
    let check_type = match check_type {
        0 => SecurityCheckType::Method,
        1 => SecurityCheckType::Getter,
        2 => SecurityCheckType::Setter,
        _ => unreachable!("an HTML::SecurityCheckType"),
    };
    match perform_a_cross_origin_security_check(vm, &LOCATION_CROSS_ORIGIN_PROPERTIES, identifier, check_type) {
        Ok(()) => true,
        Err(throw) => {
            *error = throw.value().to_raw();
            false
        }
    }
}
