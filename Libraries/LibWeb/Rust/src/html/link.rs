/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a link element decides from its attributes: the link types that apply to it, whether a change of an attribute
//! fetches and processes its linked resource again, and the destination of a module preload.
//! https://html.spec.whatwg.org/multipage/semantics.html#the-link-element
//!
//! The fetches, the style sheets and the icons that a link element has stay in C++, which keeps the link types in
//! HTMLLinkElement as the LINK_TYPE_* flags here.

use ak::Utf16StringUnits;

use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_slice;
use crate::html::microsyntaxes::is_ascii_whitespace;
use crate::html::presentational_hints::equals_ignoring_case;

// The link types that apply to a link element, as C++'s HTMLLinkElement::Relationship has them.
// https://html.spec.whatwg.org/multipage/links.html#linkTypes

pub const LINK_TYPE_ALTERNATE: u8 = 1 << 0;
pub const LINK_TYPE_STYLESHEET: u8 = 1 << 1;
pub const LINK_TYPE_PRELOAD: u8 = 1 << 2;
pub const LINK_TYPE_DNS_PREFETCH: u8 = 1 << 3;
pub const LINK_TYPE_PRECONNECT: u8 = 1 << 4;
pub const LINK_TYPE_ICON: u8 = 1 << 5;
pub const LINK_TYPE_MODULE_PRELOAD: u8 = 1 << 6;
pub const LINK_TYPE_PREFETCH: u8 = 1 << 7;

/// An attribute of a link element whose change may fetch and process its linked resource again.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ names the attribute that changed")]
pub enum LinkAttribute {
    Href,
    Crossorigin,
    As,
    Rel,
    Disabled,
    /// The type attribute in no namespace, where its change between two values does not leave both supported style
    /// sheet types.
    /// https://html.spec.whatwg.org/multipage/semantics.html#processing-the-type-attribute
    TypeOfOtherStyleSheet,
    Other,
}

/// A request destination, as C++'s Fetch::Infrastructure::RequestDestination has it.
/// https://fetch.spec.whatwg.org/#concept-request-destination
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ converts the destination to its own")]
pub enum RequestDestination {
    Audio,
    AudioWorklet,
    Document,
    Embed,
    Font,
    Frame,
    IFrame,
    Image,
    Json,
    Manifest,
    Object,
    PaintWorklet,
    Report,
    Script,
    ServiceWorker,
    SharedWorker,
    Style,
    Text,
    Track,
    Video,
    WebIdentity,
    Worker,
    Xslt,
    /// No destination.
    None,
}

fn units_slice_equals_ignoring_case(units: Utf16StringUnits<'_>, start: usize, end: usize, ascii: &str) -> bool {
    equals_ignoring_case(units_slice(units, start, end), ascii)
}

#[inline(always)]
fn unit_at(units: Utf16StringUnits<'_>, position: usize) -> u16 {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => u16::from(units[position]),
        Utf16StringUnits::Utf16(units) => units[position],
    }
}

#[inline(always)]
fn units_length(units: Utf16StringUnits<'_>) -> usize {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.len(),
        Utf16StringUnits::Utf16(units) => units.len(),
    }
}

/// The link types that apply to a link element whose rel attribute is `link_types`.
/// https://html.spec.whatwg.org/multipage/links.html#linkTypes
fn link_types(link_types: Utf16StringUnits<'_>) -> u8 {
    // To determine which link types apply to a link, a, area, or form element, the element's rel attribute must be
    // split on ASCII whitespace. The resulting tokens are the keywords for the link types that apply to that element.
    const KEYWORDS: [(&str, u8); 8] = [
        ("stylesheet", LINK_TYPE_STYLESHEET),
        ("alternate", LINK_TYPE_ALTERNATE),
        ("preload", LINK_TYPE_PRELOAD),
        ("modulepreload", LINK_TYPE_MODULE_PRELOAD),
        ("dns-prefetch", LINK_TYPE_DNS_PREFETCH),
        ("preconnect", LINK_TYPE_PRECONNECT),
        ("icon", LINK_TYPE_ICON),
        ("prefetch", LINK_TYPE_PREFETCH),
    ];
    let length = units_length(link_types);
    let mut relationship = 0;
    let mut start = 0;
    for position in 0..=length {
        if position != length && !is_ascii_whitespace(unit_at(link_types, position)) {
            continue;
        }
        if position > start
            && let Some((_, flag)) = KEYWORDS
                .iter()
                .find(|(keyword, _)| units_slice_equals_ignoring_case(link_types, start, position, keyword))
        {
            relationship |= flag;
        }
        start = position + 1;
    }
    relationship
}

/// Whether a change of `attribute` of a link element that is browsing-context connected, and whose link types fetch
/// and process a linked resource, fetches and processes it again, where `relationship` are the link types that apply to
/// it after the change and `old_relationship` those that applied before.
fn attribute_change_fetches(attribute: LinkAttribute, relationship: u8, old_relationship: u8) -> bool {
    // The appropriate times to fetch and process this type of link are:
    // - When the href attribute of the link element of an external resource link that is already browsing-context
    //   connected is changed.
    if attribute == LinkAttribute::Href {
        return true;
    }

    // - When the crossorigin attribute of the link element of an external resource link that is already
    //   browsing-context connected is set, changed, or removed.
    if relationship & (LINK_TYPE_PRECONNECT | LINK_TYPE_PREFETCH | LINK_TYPE_STYLESHEET) != 0
        && attribute == LinkAttribute::Crossorigin
    {
        return true;
    }

    // - When the as attribute of the link element of an external resource link that is already browsing-context
    //   connected is changed.
    // FIXME: - When the type attribute of the link element of an external resource link that is already
    //          browsing-context connected, but was previously not obtained due to the type attribute specifying an
    //          unsupported type for the request destination, is set, removed, or changed.
    // FIXME: - When the media attribute of the link element of an external resource link that is already
    //          browsing-context connected, but was previously not obtained due to the media attribute not matching the
    //          environment, is changed or removed.
    if relationship & LINK_TYPE_PRELOAD != 0 && attribute == LinkAttribute::As {
        return true;
    }

    // - When the external resource link is created on a link element that is already browsing-context connected.
    for link_type in [LINK_TYPE_MODULE_PRELOAD, LINK_TYPE_PREFETCH] {
        if relationship & link_type != 0 && attribute == LinkAttribute::Rel && old_relationship & link_type == 0 {
            return true;
        }
    }

    relationship & LINK_TYPE_STYLESHEET != 0
        && (
            // - When the disabled attribute of the link element of an external resource link that is already
            //   browsing-context connected is set, changed, or removed.
            attribute == LinkAttribute::Disabled
            // - When the type attribute of the link element of an external resource link that is already
            //   browsing-context connected is set or changed to a value that does not or no longer matches the
            //   Content-Type metadata of the previous obtained external resource, if any.
            // - When the type attribute of the link element of an external resource link that is already
            //   browsing-context connected, but was previously not obtained due to the type attribute specifying an
            //   unsupported type, is removed or changed.
            // NB: Only the Content-Type metadata decides whether the resource applies, so a change between two
            //     supported types needs no new fetch.
            || attribute == LinkAttribute::TypeOfOtherStyleSheet
            // AD-HOC: When the link element's type becomes a stylesheet
            || old_relationship & LINK_TYPE_STYLESHEET == 0
        )
}

/// The destination of a module preload whose as attribute is `as_attribute`, or none where it is not a module preload
/// destination.
/// https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload:fetch-and-process-the-linked-resource
fn module_preload_destination(as_attribute: Utf16StringUnits<'_>) -> RequestDestination {
    // A module preload destination is "json", "style", "text", or a script-like destination.
    const MODULE_PRELOAD_DESTINATIONS: [(&str, RequestDestination); 9] = [
        ("audioworklet", RequestDestination::AudioWorklet),
        ("paintworklet", RequestDestination::PaintWorklet),
        ("script", RequestDestination::Script),
        ("serviceworker", RequestDestination::ServiceWorker),
        ("sharedworker", RequestDestination::SharedWorker),
        ("worker", RequestDestination::Worker),
        ("style", RequestDestination::Style),
        ("json", RequestDestination::Json),
        ("text", RequestDestination::Text),
    ];
    let length = units_length(as_attribute);
    let is = |keyword: &str| units_slice_equals_ignoring_case(as_attribute, 0, length, keyword);
    if let Some((_, destination)) = MODULE_PRELOAD_DESTINATIONS.iter().find(|(keyword, _)| is(keyword)) {
        return *destination;
    }

    // NB: The as attribute is enumerated. Invalid and missing values are in no state, so step 2 uses "script".
    const OTHER_DESTINATIONS: [&str; 15] = [
        "audio",
        "document",
        "embed",
        "fetch",
        "font",
        "frame",
        "iframe",
        "image",
        "manifest",
        "object",
        "report",
        "track",
        "video",
        "webidentity",
        "xslt",
    ];
    if length == 0 || !OTHER_DESTINATIONS.iter().any(|keyword| is(keyword)) {
        return RequestDestination::Script;
    }
    RequestDestination::None
}

/// The string whose raw word is `raw`, or none for 0.
///
/// # Safety
///
/// `raw` must be 0 or the raw word of a live string, which lives for as long as the call does.
unsafe fn borrowed_string(raw: usize) -> Option<BorrowedString> {
    // SAFETY: Guaranteed by the caller.
    (raw != 0).then(|| unsafe { BorrowedString::from_raw(raw) })
}

/// The LINK_TYPE_* flags of the link types that apply to a link element whose rel attribute is the string whose raw
/// word is `rel`, or 0 for an absent attribute.
/// https://html.spec.whatwg.org/multipage/links.html#linkTypes
///
/// # Safety
///
/// `rel` must be 0 or the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_link_types(rel: usize) -> u8 {
    // SAFETY: Guaranteed by the caller.
    unsafe { borrowed_string(rel) }.map_or(0, |rel| link_types(rel.units()))
}

/// Whether a change of `attribute` of a link element fetches and processes its linked resource again, see
/// [`attribute_change_fetches`].
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_link_attribute_change_fetches(
    attribute: LinkAttribute,
    relationship: u8,
    old_relationship: u8,
) -> bool {
    attribute_change_fetches(attribute, relationship, old_relationship)
}

/// The destination of a module preload whose as attribute is the string whose raw word is `as_attribute`, or 0 for an
/// absent attribute, see [`module_preload_destination`].
///
/// # Safety
///
/// `as_attribute` must be 0 or the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_link_module_preload_destination(as_attribute: usize) -> RequestDestination {
    // SAFETY: Guaranteed by the caller.
    match unsafe { borrowed_string(as_attribute) } {
        Some(as_attribute) => module_preload_destination(as_attribute.units()),
        None => module_preload_destination(Utf16StringUnits::Ascii(&[])),
    }
}
