/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The processing model of link elements: the link types that apply to them, their attribute change steps and
//! insertion steps, and fetching and processing their linked resources up to where fetching starts.
//! https://html.spec.whatwg.org/multipage/semantics.html#the-link-element
//!
//! A link element keeps the state of these algorithms that is no cell, and its style sheets, in a LinkCore, which C++
//! embeds in HTMLLinkElement right after its HTMLElement base. The fetches and the icons that a link element has stay
//! in C++, which hooks::link_step() reaches.

use core::cell::Cell;
use core::ffi::c_void;
use core::marker::PhantomData;
use core::ptr::NonNull;
use libgc_api::Trace;
use std::rc::Rc;

use ak::Utf16StringUnits;

use crate::css::style::scope_sheets::{self, RawSheet, ScopeSheet};
use crate::css::style::sheet_input::{self, RecordInEngine};
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use crate::dom::bindings::OnMainThread;
use crate::dom::bindings::OnMainThreadByContract;
use crate::dom::bindings::node;
use crate::dom::cssom_view;
use crate::dom::element::as_element;
use crate::dom::element_core::ELEMENT_STATE_OPEN_IN_PARSER;
use crate::dom::element_objects::HTML_ELEMENT_PAYLOAD_OFFSET;
use crate::dom::hooks;
use crate::dom::hooks::ImageStep;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::hooks::LinkStep;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_OPEN_HAS_EXPECT_LINK;
use crate::dom::node_core::DocumentReadyState;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::units_slice;
use crate::html::body::changed_attribute_value;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::html::script;
use crate::html::speculative_html_parser;
use crate::stage::MainThread;
use liburl_rust::Url;
use liburl_rust::url::ExcludeFragment;
use liburl_rust::url::percent_decode_bytes;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

// The link types that apply to a link element, as LinkCore keeps them.
// https://html.spec.whatwg.org/multipage/links.html#linkTypes

pub const LINK_TYPE_ALTERNATE: u8 = 1 << 0;
pub const LINK_TYPE_STYLESHEET: u8 = 1 << 1;
pub const LINK_TYPE_PRELOAD: u8 = 1 << 2;
pub const LINK_TYPE_DNS_PREFETCH: u8 = 1 << 3;
pub const LINK_TYPE_PRECONNECT: u8 = 1 << 4;
pub const LINK_TYPE_ICON: u8 = 1 << 5;
pub const LINK_TYPE_MODULE_PRELOAD: u8 = 1 << 6;
pub const LINK_TYPE_PREFETCH: u8 = 1 << 7;

/// The state of a link element that libweb_rust keeps, which C++ embeds in HTMLLinkElement right after its
/// HTMLElement base.
#[repr(C)]
pub struct LinkCore {
    /// The number of times the link element started to fetch and process its linked resource, which tells what a fetch
    /// continues with whether the element fetched again since.
    pub current_fetch_generation: Cell<u64>,
    /// The LINK_TYPE_* flags of the link types that apply to the link element.
    pub relationship: Cell<u8>,
    /// The LINK_* flags of the link element.
    pub flags: Cell<u8>,
    /// The sheet associated with the link, a HeldSheet<Rc<NativeStyleSheet>>, which the list of its document or shadow
    /// root holds while the link holds it.
    loaded_style_sheet: SheetSlot,
    /// The style sheet the link had when it was disabled, a HeldSheet<ScopeSheet>, and the fetch generation then:
    /// enabling the link again before it starts another fetch puts the sheet back.
    style_sheet_kept_while_disabled: SheetSlot,
    pub loaded_style_sheet_fetch_generation: Cell<u64>,
    style_sheet_kept_while_disabled_fetch_generation: Cell<u64>,
}

// SAFETY: Visits the sheets the link element holds.
unsafe impl Trace for LinkCore {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.loaded_style_sheet().trace(visitor);
        self.style_sheet_kept_while_disabled().trace(visitor);
    }
}

/// A pointer to a sheet whose references the field holds, seen through a HeldSheet.
#[repr(transparent)]
pub struct SheetSlot(Cell<*const c_void>);

/// A sheet an element holds, as an `Rc` or as a [`ScopeSheet`], which also keeps the state of the sheet alive.
#[repr(transparent)]
pub(crate) struct HeldSheet<T: RawSheet>(Cell<*const NativeStyleSheet>, PhantomData<T>);

impl<T: RawSheet> Default for HeldSheet<T> {
    fn default() -> Self {
        Self(Cell::new(core::ptr::null()), PhantomData)
    }
}

impl<T: RawSheet> HeldSheet<T> {
    pub(crate) fn get(&self) -> Option<Rc<NativeStyleSheet>> {
        let sheet = self.0.get();
        // SAFETY: A held sheet is a live sheet that an Rc owns.
        (!sheet.is_null()).then(|| unsafe { NativeStyleSheet::retained_from_raw(sheet) })
    }

    fn is_some(&self) -> bool {
        !self.0.get().is_null()
    }

    pub(crate) fn take(&self) -> Option<T> {
        let sheet = self.0.replace(std::ptr::null());
        // SAFETY: The field owned what into_raw() left.
        (!sheet.is_null()).then(|| unsafe { T::from_raw(sheet) })
    }

    pub(crate) fn set(&self, sheet: Option<T>) {
        drop(self.take());
        if let Some(sheet) = sheet {
            self.0.set(sheet.into_raw());
        }
    }
}

// SAFETY: Visits the state of the sheet, which traces the sheet.
unsafe impl<T: RawSheet> Trace for HeldSheet<T> {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: A held sheet is a live sheet.
        if let (Some(raw_visitor), Some(sheet)) = (visitor.as_raw(), unsafe { self.0.get().as_ref() }) {
            scope_sheets::visit(sheet, raw_visitor);
        }
    }
}

/// Whether the preload of the link element was not obtained due to its media attribute not matching the environment.
/// https://html.spec.whatwg.org/multipage/links.html#link-type-preload:attr-link-media
pub const LINK_PRELOAD_NOT_OBTAINED_DUE_TO_MEDIA: u8 = 1 << 0;
/// https://html.spec.whatwg.org/multipage/semantics.html#explicitly-enabled
pub const LINK_EXPLICITLY_ENABLED: u8 = 1 << 1;
/// Whether the expect link type applies to the link element, which creates an internal resource link.
/// https://html.spec.whatwg.org/multipage/links.html#link-type-expect
pub const LINK_EXPECT: u8 = 1 << 2;

/// Where the LinkCore of a link element starts: right after its HTMLElement base.
const LINK_CORE_OFFSET: usize = HTML_ELEMENT_PAYLOAD_OFFSET;

impl LinkCore {
    fn loaded_style_sheet(&self) -> &HeldSheet<Rc<NativeStyleSheet>> {
        // SAFETY: A HeldSheet is a transparent SheetSlot, and this field only ever holds an Rc.
        unsafe { &*(&raw const self.loaded_style_sheet).cast() }
    }

    fn style_sheet_kept_while_disabled(&self) -> &HeldSheet<ScopeSheet> {
        // SAFETY: A HeldSheet is a transparent SheetSlot, and this field only ever holds a ScopeSheet.
        unsafe { &*(&raw const self.style_sheet_kept_while_disabled).cast() }
    }

    fn has(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    fn set(&self, flag: u8, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }
}

/// The LinkCore of `link`, a link element.
fn link_core(link: &NodeRef) -> &LinkCore {
    assert_eq!(link.class_id(), NodeClassId::HTMLLinkElement);
    // SAFETY: HTMLLinkElement holds a LinkCore at LINK_CORE_OFFSET, which HTML/HTMLLinkElement.cpp asserts, and it lives
    //         for as long as the element does.
    unsafe {
        NonNull::from(link.cell())
            .cast::<u8>()
            .add(LINK_CORE_OFFSET)
            .cast::<LinkCore>()
            .as_ref()
    }
}

/// The LINK_TYPE_* flags of the link types that apply to `link`, a link element.
pub fn link_types_of(cx: impl OnMainThread, link: &NodeCell) -> u8 {
    link_core(&node(cx, link)).relationship.get()
}

/// The number of times `link`, a link element, started to fetch and process its linked resource.
pub fn current_fetch_generation(cx: impl OnMainThread, link: &NodeCell) -> u64 {
    link_core(&node(cx, link)).current_fetch_generation.get()
}

/// An attribute of a link element whose change may fetch and process its linked resource again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkAttribute {
    Href,
    Crossorigin,
    As,
    Rel,
    Disabled,
    /// The type attribute in no namespace, where its change between two values does not leave both supported style
    /// sheet types.
    /// https://html.spec.whatwg.org/multipage/semantics.html#processing-the-type-attribute
    TypeOfOtherStyleSheet,
    /// The media attribute in no namespace, where it was changed or removed while the linked resource was not obtained
    /// due to the media attribute not matching the environment.
    /// https://html.spec.whatwg.org/multipage/links.html#link-type-preload:attr-link-media
    MediaOfResourceNotObtained,
    Other,
}

/// https://fetch.spec.whatwg.org/#concept-request-destination
///
/// NB: Laid out as RequestDestination in LibWebCommon/Fetch/Infrastructure/HTTP/RequestDestination.h.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
}

fn units_slice_equals_ignoring_case(units: Utf16StringUnits<'_>, start: usize, end: usize, ascii: &str) -> bool {
    equals_ignoring_case(units_slice(units, start, end), ascii)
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
    let length = link_types.len();
    let mut relationship = 0;
    let mut start = 0;
    for position in 0..=length {
        if position != length && !is_ascii_whitespace(link_types.code_unit_at(position)) {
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

/// Whether the blocking attribute value `tokens` holds the render token.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#blocking-attribute
fn blocking_tokens_contain_render(tokens: Utf16StringUnits<'_>) -> bool {
    let length = tokens.len();
    let mut start = 0;
    for position in 0..=length {
        if position != length && !is_ascii_whitespace(tokens.code_unit_at(position)) {
            continue;
        }
        if position > start && units_slice_equals_ignoring_case(tokens, start, position, "render") {
            return true;
        }
        start = position + 1;
    }
    false
}

/// Whether the expect link type applies to a link element whose rel attribute is `link_types`.
fn has_expect_link_type(link_types: Utf16StringUnits<'_>) -> bool {
    let length = link_types.len();
    let mut start = 0;
    for position in 0..=length {
        if position != length && !is_ascii_whitespace(link_types.code_unit_at(position)) {
            continue;
        }
        if position > start && units_slice_equals_ignoring_case(link_types, start, position, "expect") {
            return true;
        }
        start = position + 1;
    }
    false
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
    // - When the media attribute of the link element of an external resource link that is already browsing-context
    //   connected, but was previously not obtained due to the media attribute not matching the environment, is
    //   changed or removed.
    if relationship & LINK_TYPE_PRELOAD != 0
        && matches!(attribute, LinkAttribute::As | LinkAttribute::MediaOfResourceNotObtained)
    {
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
pub fn module_preload_destination(as_attribute: Utf16StringUnits<'_>) -> Option<RequestDestination> {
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
    let length = as_attribute.len();
    let is = |keyword: &str| units_slice_equals_ignoring_case(as_attribute, 0, length, keyword);
    if let Some((_, destination)) = MODULE_PRELOAD_DESTINATIONS.iter().find(|(keyword, _)| is(keyword)) {
        return Some(*destination);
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
        return Some(RequestDestination::Script);
    }
    None
}

/// The code points of `units`, as parsing a MIME type takes them.
pub(super) fn code_points(units: Utf16StringUnits<'_>) -> Vec<char> {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().map(|&unit| char::from(unit)).collect()
        }
        Utf16StringUnits::Utf16(units) => char::decode_utf16(units.iter().copied())
            .map(|code_point| code_point.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect(),
    }
}

/// Whether `type_`, the value of the type attribute of a link element, or none for an absent attribute, is a supported
/// style sheet type.
fn is_supported_style_sheet_type_attribute(type_: Option<Utf16StringUnits<'_>>) -> bool {
    // The default type for resources given by the stylesheet keyword is text/css.
    let Some(type_) = type_ else {
        return true;
    };
    MimeType::parse(&code_points(type_))
        .is_some_and(|mime_type| mime_type.type_() == "text" && mime_type.subtype() == "css")
}

/// https://html.spec.whatwg.org/multipage/infrastructure.html#browsing-context-connected
fn is_browsing_context_connected(node: NodeRef) -> bool {
    // A node is browsing-context connected when it is connected and its shadow-including root's browsing context is
    // non-null.
    // NB: A connected node's shadow-including root is its node document.
    node.is_connected() && node_document_has_a_browsing_context(node)
}

fn node_document_has_a_browsing_context(node: NodeRef) -> bool {
    node.document_core().has_browsing_context()
}

/// Whether the link types in `relationship` fetch and process a linked resource.
fn should_fetch_and_process_resource_type(relationship: u8) -> bool {
    // https://html.spec.whatwg.org/multipage/links.html#link-type-dns-prefetch:fetch-and-process-the-linked-resource
    // https://html.spec.whatwg.org/multipage/links.html#link-type-preconnect:fetch-and-process-the-linked-resource
    // https://html.spec.whatwg.org/multipage/links.html#link-type-preload:fetch-and-process-the-linked-resource
    // https://html.spec.whatwg.org/multipage/links.html#link-type-stylesheet:fetch-and-process-the-linked-resource
    // https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload:fetch-and-process-the-linked-resource
    // https://html.spec.whatwg.org/multipage/links.html#link-type-prefetch:fetch-and-process-the-linked-resource
    if relationship
        & (LINK_TYPE_DNS_PREFETCH
            | LINK_TYPE_PRECONNECT
            | LINK_TYPE_PRELOAD
            | LINK_TYPE_MODULE_PRELOAD
            | LINK_TYPE_PREFETCH
            | LINK_TYPE_STYLESHEET)
        != 0
    {
        return true;
    }

    // AD-HOC: The spec is underspecified for fetching and processing rel="icon". See:
    //         https://github.com/whatwg/html/issues/1769
    relationship & LINK_TYPE_ICON != 0
}

/// The value of the attribute of `link` whose qualified name is `name`, as getting it by name finds it, or the empty
/// string where it has none.
fn attribute_value(main_thread: &MainThread<'_>, link: NodeRef, name: usize) -> ak::Utf16String {
    let element = as_element(main_thread, link);
    attribute(element, name).map_or_else(ak::Utf16String::default, StringField::to_utf16_string)
}

/// Whether the value of the attribute of `link` whose qualified name is `name`, or the empty string where it has none,
/// is the empty string.
fn attribute_is_empty(main_thread: &MainThread<'_>, link: NodeRef, name: usize) -> bool {
    let element = as_element(main_thread, link);
    attribute(element, name).is_none_or(StringField::is_empty)
}

/// Whether the media attribute of `link` matches the environment, where the empty string stands for an absent one.
/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#matches-the-environment
fn media_attribute_matches_environment(main_thread: &mut MainThread<'_>, link: NodeRef) -> bool {
    let media = attribute_value(main_thread, link, ak::fly_string_raw!("media"));
    hooks::image_step(
        main_thread,
        link,
        ImageStep::MediaMatchesTheEnvironment,
        media.raw_identity(),
        None,
    ) != 0.0
}

/// The attribute change steps of a link element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    link: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    let core = link_core(&link);
    let local_name = name.local_name().raw_identity();
    let is = |attribute_name: usize| local_name == attribute_name;

    // 4.6.7 Link types - https://html.spec.whatwg.org/multipage/links.html#linkTypes
    let old_relationship = core.relationship.get();
    let had_expect = core.has(LINK_EXPECT);
    if is(ak::fly_string_raw!("rel")) {
        let relationship =
            changed_attribute_value(main_thread, link, name, |value| link_types(value.units())).unwrap_or(0);
        core.relationship.set(relationship);

        // NB: A link that no longer represents a stylesheet will not run stylesheet completion steps.
        if old_relationship & LINK_TYPE_STYLESHEET != 0 && relationship & LINK_TYPE_STYLESHEET == 0 {
            hooks::link_step(main_thread, link, LinkStep::CancelPendingStyleSheetProcessing, 0);
        }

        // NB: Only the rel attribute in no namespace gives the link types.
        if name.namespace().is_none() {
            let has_expect =
                changed_attribute_value(main_thread, link, name, |value| has_expect_link_type(value.units()))
                    .unwrap_or(false);
            core.set(LINK_EXPECT, has_expect);
            if has_expect {
                link.document_core().set_open_flag(DOCUMENT_OPEN_HAS_EXPECT_LINK, true);
            }
        }
    }
    let relationship = core.relationship.get();

    // https://html.spec.whatwg.org/multipage/links.html#link-type-expect
    // Whenever any of the following conditions occur for a link element el:
    //  - the expect internal resource link is created on el that is already browsing-context connected;
    //  - an expect internal resource link has been created on el, el is already browsing-context connected, and el's
    //    href attribute is set, changed, or removed; or
    //  - an expect internal resource link has been created on el, el is already browsing-context connected, and el's
    //    media attribute is set, changed, or removed,
    // then process el.
    // NB: A link that no longer has the link type is processed too, so that it stops blocking rendering.
    // AD-HOC: So is one whose blocking attribute changes, which changes whether it is potentially render-blocking.
    let expect_link_attribute_changed = is(ak::fly_string_raw!("rel"))
        || is(ak::fly_string_raw!("href"))
        || is(ak::fly_string_raw!("media"))
        || is(ak::fly_string_raw!("blocking"));
    // NB: The link is processed after the steps below, which can fetch and process an external resource of the link,
    //     and unblock rendering on it as that ends.
    let processes_expect_link =
        expect_link_attribute_changed && (core.has(LINK_EXPECT) || had_expect) && is_browsing_context_connected(link);
    let mut refetched = false;

    // https://html.spec.whatwg.org/multipage/semantics.html#the-link-element:explicitly-enabled
    // Whenever the disabled attribute is removed, set the link element's explicitly enabled attribute to true.
    let is_disabled = is(ak::fly_string_raw!("disabled"));
    let disabled_was_removed = is_disabled && changed_attribute_value(main_thread, link, name, |_| ()).is_none();
    if disabled_was_removed {
        core.set(LINK_EXPLICITLY_ENABLED, true);
    }

    if relationship & LINK_TYPE_STYLESHEET != 0 {
        if is_disabled {
            remove_style_sheet_of_disabled_link(link);
        } else if is(ak::fly_string_raw!("media"))
            && let Some(sheet) = core.loaded_style_sheet().get()
        {
            changed_attribute_value(main_thread, link, name, |media| {
                sheet.media().set_media_text(media.units());
            })
            .unwrap_or_else(|| sheet.media().set_media_text(Utf16StringUnits::Ascii(&[])));
            // SAFETY: The steps run on the main thread.
            sheet_input::media_changed(unsafe { OnMainThreadByContract::new() }, &sheet, false);
        }
    }

    if disabled_was_removed && let Some(sheet) = core.style_sheet_kept_while_disabled().take() {
        let may_associate = relationship & LINK_TYPE_STYLESHEET != 0 && is_browsing_context_connected(link);
        if may_associate
            && core.style_sheet_kept_while_disabled_fetch_generation.get() == core.current_fetch_generation.get()
        {
            let origin_clean = sheet.flag(NativeStyleSheetFlag::OriginClean);
            associate_style_sheet(link, sheet, origin_clean);
            return;
        }
    }

    if should_fetch_and_process_resource_type(relationship) && is_browsing_context_connected(link) {
        let has_namespace = name.namespace().is_some();
        let attribute = if is(ak::fly_string_raw!("href")) {
            LinkAttribute::Href
        } else if is(ak::fly_string_raw!("crossorigin")) {
            LinkAttribute::Crossorigin
        } else if is(ak::fly_string_raw!("as")) {
            LinkAttribute::As
        } else if is(ak::fly_string_raw!("rel")) {
            LinkAttribute::Rel
        } else if is_disabled {
            LinkAttribute::Disabled
        } else if !has_namespace
            && is(ak::fly_string_raw!("type"))
            && value_changed
            && !(is_supported_style_sheet_type_attribute(old_value.as_ref().map(BorrowedString::units))
                && changed_attribute_value(main_thread, link, name, |value| {
                    is_supported_style_sheet_type_attribute(Some(value.units()))
                })
                .unwrap_or_else(|| is_supported_style_sheet_type_attribute(None)))
        {
            LinkAttribute::TypeOfOtherStyleSheet
        } else if !has_namespace
            && is(ak::fly_string_raw!("media"))
            && value_changed
            && core.has(LINK_PRELOAD_NOT_OBTAINED_DUE_TO_MEDIA)
        {
            LinkAttribute::MediaOfResourceNotObtained
        } else {
            LinkAttribute::Other
        };
        if attribute_change_fetches(attribute, relationship, old_relationship) {
            fetch_and_process_the_linked_resource(main_thread, link);
            refetched = true;
        }
    }

    // NB: Disabling the link starts a fetch, which its setup steps end right away, so the kept sheet belongs with the
    //     generation that leaves.
    if is_disabled && !disabled_was_removed && core.style_sheet_kept_while_disabled().is_some() {
        core.style_sheet_kept_while_disabled_fetch_generation
            .set(core.current_fetch_generation.get());
    }

    if processes_expect_link || (refetched && core.has(LINK_EXPECT)) {
        process_internal_resource_link(main_thread, link);
    }
}

fn remove_style_sheet_of_disabled_link(link: NodeRef) {
    let core = link_core(&link);
    let Some(sheet) = core.loaded_style_sheet().get() else {
        return;
    };
    let entry = scope_sheets::remove_a_css_style_sheet(scope_sheets::style_scope_of(link), &sheet, RecordInEngine::Yes);
    // AD-HOC: The link keeps the sheet aside while it's disabled, so that enabling it again before anything
    //         else about it changes puts the sheet back at once, rather than leaving the link without a sheet
    //         until a new fetch completes. Only a sheet from the link's latest fetch is kept.
    core.loaded_style_sheet().set(None);
    if core.loaded_style_sheet_fetch_generation.get() == core.current_fetch_generation.get() {
        core.style_sheet_kept_while_disabled().set(Some(entry));
    }
}

pub(crate) fn associate_style_sheet(link: NodeRef, entry: ScopeSheet, origin_clean: bool) {
    let core = link_core(&link);
    let sheet = entry.retained();
    core.loaded_style_sheet().set(Some(sheet.clone()));
    let alternate = core.relationship.get() & LINK_TYPE_ALTERNATE != 0 && !core.has(LINK_EXPLICITLY_ENABLED);
    // SAFETY: The steps run on the main thread.
    let cx = unsafe { OnMainThreadByContract::new() };
    scope_sheets::initialize_a_css_style_sheet(cx, link, entry, alternate, origin_clean, RecordInEngine::Yes);
    core.loaded_style_sheet_fetch_generation
        .set(core.current_fetch_generation.get());

    // NB: Removing disabled explicitly enables the sheet, even if its title would disable it.
    if core.has(LINK_EXPLICITLY_ENABLED) {
        sheet_input::set_disabled(cx, &sheet, false);
    }
}

/// Removes the style sheet associated with `link`, a link element, if any.
pub fn remove_associated_css_style_sheet(cx: impl OnMainThread, link: &NodeCell) {
    let link = node(cx, link);
    let core = link_core(&link);
    if let Some(sheet) = core.loaded_style_sheet().get() {
        scope_sheets::remove_a_css_style_sheet(scope_sheets::style_scope_of(link), &sheet, RecordInEngine::Yes);
        core.loaded_style_sheet().set(None);
    }
}

/// The state of the style sheet associated with `link`, a link element, or null.
pub fn associated_css_style_sheet(cx: impl OnMainThread, link: &NodeCell) -> *const c_void {
    link_core(&node(cx, link))
        .loaded_style_sheet()
        .get()
        .map_or(core::ptr::null(), |sheet| sheet.companion())
}

/// The removing steps of a link element.
pub(crate) fn removing_steps(_: &mut MainThread<'_>, link: NodeRef, _: IsSubtreeRoot, _: NodeRef, _: NodeRef) {
    let core = link_core(&link);
    core.style_sheet_kept_while_disabled().set(None);
    if let Some(sheet) = core.loaded_style_sheet().get() {
        // NB: We can't use `old_root` here. When this link element is nested
        //     inside a shadow tree within a larger removed subtree, `old_root`
        //     is the outer subtree's root, not the shadow root that actually
        //     contains our stylesheet. Use the sheet's own tracked owning
        //     root, which is the one whose style scope owns it.
        scope_sheets::remove_from_its_list(&sheet);
        core.loaded_style_sheet().set(None);
    }
}

/// The moving steps of a link element.
pub(crate) fn moving_steps(_: &mut MainThread<'_>, link: NodeRef, _: IsSubtreeRoot, _: NodeRef) {
    if let Some(sheet) = link_core(&link).loaded_style_sheet().get() {
        scope_sheets::move_sheet(&sheet);
    }
}

/// Releases the sheets of `link`, a link element, as it dies.
pub(crate) fn release(main_thread: &MainThread<'_>, link: &NodeCell) {
    // SAFETY: The element is live until it is destroyed, which is now.
    let link = unsafe { NodeRef::from_cell(link, main_thread) };
    let core = link_core(&link);
    core.loaded_style_sheet().set(None);
    core.style_sheet_kept_while_disabled().set(None);
}

/// # Safety
///
/// The link must be live, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_link_associated_css_style_sheet(link: &NodeCell) -> *const c_void {
    // SAFETY: Guaranteed by the caller.
    associated_css_style_sheet(unsafe { OnMainThreadByContract::new() }, link)
}

/// # Safety
///
/// As for [`rust_link_associated_css_style_sheet`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_link_remove_associated_css_style_sheet(link: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    remove_associated_css_style_sheet(unsafe { OnMainThreadByContract::new() }, link);
}

/// Traces the sheets of the link element whose LinkCore is `core`.
///
/// # Safety
///
/// `core` must be the core of a live link element, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_link_core(core: &LinkCore, visitor: *mut libgc_api::capi::GCVisitor) {
    // SAFETY: Guaranteed by the caller.
    core.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}

/// The insertion steps of a link element.
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, link: NodeRef) {
    if !node_document_has_a_browsing_context(link) {
        return;
    }

    if should_fetch_and_process_resource_type(link_core(&link).relationship.get())
        && is_browsing_context_connected(link)
    {
        // The appropriate times to fetch and process this type of link are:
        //  - When the external resource link is created on a link element that is already browsing-context connected.
        //  - When the external resource link's link element becomes browsing-context connected.
        fetch_and_process_the_linked_resource(main_thread, link);
    }

    // https://html.spec.whatwg.org/multipage/links.html#link-type-expect
    // Whenever an expect internal resource link has been created on el and el becomes browsing-context connected,
    // process el.
    if link_core(&link).has(LINK_EXPECT) && is_browsing_context_connected(link) {
        // NB: The link may have got the link type in another document.
        link.document_core().set_open_flag(DOCUMENT_OPEN_HAS_EXPECT_LINK, true);
        process_internal_resource_link(main_thread, link);
    }
}

/// Whether `element` is in the render-blocking element set of its node document.
fn is_render_blocking(element: NodeRef) -> bool {
    // SAFETY: The element is live.
    unsafe { script::web_dom_element_is_render_blocking(element.cell().into()) }
}

/// https://html.spec.whatwg.org/multipage/links.html#process-internal-resource-link
fn process_internal_resource_link(main_thread: &mut MainThread<'_>, link: NodeRef) {
    // AD-HOC: A link that is also a style sheet link blocks rendering on its style sheet, and stops once processing
    //         that is done, which shares its entry in the render-blocking element set. So such a link is left to it.
    if link_core(&link).relationship.get() & LINK_TYPE_STYLESHEET != 0 {
        return;
    }

    // To process internal resource link given a link element el, run these steps:
    let block = should_block_rendering_on_expect_link(main_thread, link);
    // SAFETY: The link is live.
    unsafe {
        if block {
            script::web_dom_element_block_rendering(link.cell().into());
        } else {
            script::web_dom_element_unblock_rendering(link.cell().into());
        }
    }
}

/// Whether processing the internal resource link of `link` blocks rendering on it rather than unblocking it.
fn should_block_rendering_on_expect_link(main_thread: &mut MainThread<'_>, link: NodeRef) -> bool {
    // 1. Let doc be el's node document.
    let document = link.document();

    // NB: A link element without an href attribute creates no link, see below.
    let Some(href) = attribute_in_no_namespace(as_element(main_thread, link), ak::fly_string_raw!("href"))
        .map(StringField::to_utf16_string)
    else {
        return false;
    };

    // 2. Let url be the result of encoding-parsing a URL given el's href attribute's value, relative to doc.
    let url = hooks::encoding_parse_url(main_thread, link, &href);

    // 3. If this fails, or if url does not equal doc's URL with exclude fragments set to true, then unblock rendering
    //    on el and return.
    let document_url = speculative_html_parser::document_url(document.cell());
    let Some(url) =
        url.filter(|url| url.serialize(ExcludeFragment::Yes) == document_url.serialize(ExcludeFragment::Yes))
    else {
        return false;
    };

    // 4. Let indicatedElement be the result of selecting the indicated part given doc and url.
    let indicated_element = select_the_indicated_element(main_thread, document, &url);

    // 5. If all of the following are true:
    //    - doc's current document readiness is "loading";
    //    - el creates an internal resource link;
    //    - el is browsing-context connected;
    //    - el's rel attribute contains expect;
    //    - el is potentially render-blocking;
    //    - el's media attribute matches the environment; and
    //    - indicatedElement is not an element, or is on a stack of open elements of an HTML parser whose associated
    //      Document is doc,
    //    then block rendering on el.
    // 6. Otherwise, unblock rendering on el.
    document.document_core().readiness() == DocumentReadyState::Loading
        && link_core(&link).has(LINK_EXPECT)
        && is_browsing_context_connected(link)
        // NB: Only the blocking attribute makes an expect link potentially render-blocking, as a link element is only
        //     implicitly potentially render-blocking as a style sheet link, which is left to its style sheet.
        && attribute_in_no_namespace(as_element(main_thread, link), ak::fly_string_raw!("blocking"))
            .is_some_and(|tokens| blocking_tokens_contain_render(tokens.units()))
        && media_attribute_matches_environment(main_thread, link)
        && indicated_element.is_none_or(|element| {
            element
                .element_core()
                .is_some_and(|core| core.has_state_flag(ELEMENT_STATE_OPEN_IN_PARSER))
        })
}

/// The element that selecting the indicated part given `document` and `url` gives, or None where it gives no element,
/// for a URL that equals the document's URL with its fragment excluded.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#select-the-indicated-part
fn select_the_indicated_element(main_thread: &MainThread<'_>, document: NodeRef, url: &Url) -> Option<NodeRef> {
    // 2. Let fragment be url's fragment.
    let fragment = url.fragment()?;

    // 3. If fragment is the empty string, then return the special value top of the document.
    if fragment.is_empty() {
        return None;
    }

    // 4. Let potentialIndicatedElement be the result of finding a potential indicated element given document and
    //    fragment.
    // 5. If potentialIndicatedElement is not null, then return potentialIndicatedElement.
    let fragment_units: Vec<u16> = fragment.encode_utf16().collect();
    if let Some(element) = find_a_potential_indicated_element(main_thread, document, &fragment_units) {
        return Some(element);
    }

    // 6. Let fragmentBytes be the result of percent-decoding fragment.
    // 7. Let decodedFragment be the result of running UTF-8 decode without BOM on fragmentBytes.
    let decoded_fragment = String::from_utf8_lossy(&percent_decode_bytes(fragment.as_bytes()))
        .encode_utf16()
        .collect::<Vec<u16>>();

    // 8. Set potentialIndicatedElement to the result of finding a potential indicated element given document and
    //    decodedFragment.
    // 9. If potentialIndicatedElement is not null, then return potentialIndicatedElement.
    // 10. If decodedFragment is an ASCII case-insensitive match for the string "top", then return the top of the
    //     document.
    // 11. Return null.
    find_a_potential_indicated_element(main_thread, document, &decoded_fragment)
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#find-a-potential-indicated-element
fn find_a_potential_indicated_element(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    fragment: &[u16],
) -> Option<NodeRef> {
    // To find a potential indicated element given a Document document and a string fragment, run these steps:
    // 1. If there is an element in the document tree whose root is document and that has an ID equal to fragment,
    //    then return the first such element in tree order.
    let fragment_string = ak::Utf16String::from_utf16(fragment);
    if let Some(element) = get_an_element_by_id(document, fragment_string.as_units()) {
        return Some(element);
    }

    // 2. If there is an a element in the document tree whose root is document that has a name attribute whose value
    //    is equal to fragment, then return the first such element in tree order.
    // 3. Return null.
    let name = ak::fly_string_raw!("name");
    document.descendants().find(|node| {
        node.class_id().is_a(NodeClassId::HTMLAnchorElement)
            && attribute_in_no_namespace(as_element(main_thread, *node), name).is_some_and(|value| {
                let units = value.units();
                units.len() == fragment.len()
                    && (0..fragment.len()).all(|index| units.code_unit_at(index) == fragment[index])
            })
    })
}

/// https://html.spec.whatwg.org/multipage/links.html#process-internal-resource-links
pub(crate) fn process_internal_resource_links(main_thread: &mut MainThread<'_>, document: NodeRef) {
    process_internal_resource_links_of(main_thread, document, None);
}

/// Processes the internal resource links of `document` that `element` finishing parsing or being inserted can change,
/// which are those whose target `element` may be.
pub(crate) fn process_internal_resource_links_for_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    element: NodeRef,
) {
    process_internal_resource_links_of(main_thread, document, Some(element));
}

fn process_internal_resource_links_of(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    parsed_element: Option<NodeRef>,
) {
    // OPTIMIZATION: A document none of whose link elements ever had the expect link type has no expect links to process.
    if !document.document_core().has_open_flag(DOCUMENT_OPEN_HAS_EXPECT_LINK) {
        return;
    }

    // To process internal resource links given a Document doc:
    // 1. For each expect link element link in doc's render-blocking element set, process link.
    // NB: An element can only join the render-blocking element set while the document has no body element, so the
    //     expect links in it are outside of the body element, unless script moved them there since.
    let mut links = Vec::new();
    let Some(document_element) = cssom_view::document_element(document) else {
        return;
    };
    let is_expect_link_blocking_rendering = |node: &NodeRef| {
        node.class_id() == NodeClassId::HTMLLinkElement && link_core(node).has(LINK_EXPECT) && is_render_blocking(*node)
    };
    for child in document_element.children() {
        if child.class_id() == NodeClassId::HTMLBodyElement {
            continue;
        }
        if is_expect_link_blocking_rendering(&child) {
            links.push(child);
        }
        links.extend(child.descendants().filter(is_expect_link_blocking_rendering));
    }
    for link in links {
        // OPTIMIZATION: An element finishing parsing or being inserted only changes what a link whose target it may be
        //               does, which saves looking for the targets of the others.
        if let Some(element) = parsed_element
            && !may_be_target_of(main_thread, link, element)
        {
            continue;
        }
        process_internal_resource_link(main_thread, link);
    }
}

/// Whether `node` is an element that a URL's fragment may indicate: one with an ID, or an a element with a name.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#find-a-potential-indicated-element
pub(crate) fn may_be_indicated(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    let Some(core) = node.element_core() else {
        return false;
    };
    core.id().is_some()
        || (node.class_id().is_a(NodeClassId::HTMLAnchorElement)
            && attribute_in_no_namespace(as_element(main_thread, node), ak::fly_string_raw!("name")).is_some())
}

/// Whether `element` may be what the fragment of the href of `link` indicates, by its ID or, for an a element, by its
/// name. Where that is unclear, it may be.
fn may_be_target_of(main_thread: &mut MainThread<'_>, link: NodeRef, element: NodeRef) -> bool {
    let Some(href) = attribute_in_no_namespace(as_element(main_thread, link), ak::fly_string_raw!("href"))
        .map(StringField::to_utf16_string)
    else {
        return true;
    };
    let Some(url) = hooks::encoding_parse_url(main_thread, link, &href) else {
        return true;
    };
    let Some(fragment) = url.fragment() else {
        return true;
    };
    let decoded_fragment = String::from_utf8_lossy(&percent_decode_bytes(fragment.as_bytes())).into_owned();
    let matches = |units: Utf16StringUnits<'_>| {
        let string = String::from_utf16_lossy(
            &(0..units.len())
                .map(|index| units.code_unit_at(index))
                .collect::<Vec<_>>(),
        );
        string == fragment || string == decoded_fragment
    };
    element
        .element_core()
        .and_then(|core| core.id())
        .is_some_and(|id| matches(id.units()))
        || (element.class_id().is_a(NodeClassId::HTMLAnchorElement)
            && attribute_in_no_namespace(as_element(main_thread, element), ak::fly_string_raw!("name"))
                .is_some_and(|name| matches(name.units())))
}

/// https://html.spec.whatwg.org/multipage/semantics.html#fetch-and-process-the-linked-resource
fn fetch_and_process_the_linked_resource(main_thread: &mut MainThread<'_>, link: NodeRef) {
    let core = link_core(&link);
    core.current_fetch_generation
        .set(core.current_fetch_generation.get() + 1);
    core.set(LINK_PRELOAD_NOT_OBTAINED_DUE_TO_MEDIA, false);

    let relationship = core.relationship.get();
    let (step, argument) = if relationship
        & !(LINK_TYPE_DNS_PREFETCH
            | LINK_TYPE_PRECONNECT
            | LINK_TYPE_PRELOAD
            | LINK_TYPE_MODULE_PRELOAD
            | LINK_TYPE_PREFETCH)
        != 0
    {
        default_fetch_and_process_the_linked_resource(main_thread, link, relationship)
    } else if relationship & LINK_TYPE_MODULE_PRELOAD != 0 {
        fetch_and_process_the_linked_modulepreload_resource(main_thread, link)
    } else if relationship & LINK_TYPE_PRELOAD != 0 {
        fetch_and_process_the_linked_preload_resource(main_thread, link)
    } else if relationship & LINK_TYPE_PREFETCH != 0 {
        fetch_and_process_the_linked_prefetch_resource(main_thread, link)
    } else if relationship & LINK_TYPE_PRECONNECT != 0 {
        (LinkStep::FetchAndProcessPreconnect, 0)
    } else if relationship & LINK_TYPE_DNS_PREFETCH != 0 {
        (LinkStep::FetchAndProcessDnsPrefetch, 0)
    } else {
        (LinkStep::FetchNothing, 0)
    };

    // NB: The step cancels the pending processing of the style sheet resource of the element and stops its fetch before
    //     it does anything else. The checks above come first, as they only read the attributes of the element and the
    //     environment, which that changes nothing of.
    hooks::link_step(main_thread, link, step, argument);
}

/// The step that ends the default fetch and process the linked resource steps for `link`, whose link types are
/// `relationship`, with its argument.
/// https://html.spec.whatwg.org/multipage/semantics.html#default-fetch-and-process-the-linked-resource
fn default_fetch_and_process_the_linked_resource(
    main_thread: &mut MainThread<'_>,
    link: NodeRef,
    relationship: u8,
) -> (LinkStep, usize) {
    let element = as_element(main_thread, link);

    // https://html.spec.whatwg.org/multipage/semantics.html#the-link-element:attr-link-href-4
    // If both the href and imagesrcset attributes are absent, then the element does not define a link.
    // FIXME: Support imagesrcset attribute
    let defines_no_link = attribute(element, ak::fly_string_raw!("href")).is_none()
        || attribute_in_no_namespace(element, ak::fly_string_raw!("href")).is_none_or(StringField::is_empty);

    // https://html.spec.whatwg.org/multipage/links.html#link-type-stylesheet:linked-resource-fetch-setup-steps
    // https://html.spec.whatwg.org/multipage/semantics.html#processing-the-type-attribute
    // If the type attribute is present, then the user agent must assume that the resource is of the given type (even
    // if that is not a valid MIME type string, e.g. the empty string). [...] If the UA does not support the given MIME
    // type for the given link relationship, then the UA should not fetch and process the linked resource
    // NB: The linked resource fetch setup steps check this before the steps that create the request, which change
    //     nothing, and which end the same way where the request is null.
    let is_unsupported_style_sheet = relationship & LINK_TYPE_ICON == 0
        && relationship & LINK_TYPE_STYLESHEET != 0
        && !is_supported_style_sheet_type_attribute(
            attribute_in_no_namespace(element, ak::fly_string_raw!("type")).map(StringField::units),
        );

    if defines_no_link || is_unsupported_style_sheet {
        // AD-HOC: The style sheet of an earlier fetch no longer applies.
        return (LinkStep::RemoveAssociatedStyleSheet, 0);
    }

    (LinkStep::DefaultFetchAndProcess, 0)
}

/// The step that ends the fetch and process the linked resource steps for the preload link type for `link`, with its
/// argument.
/// https://html.spec.whatwg.org/multipage/links.html#link-type-preload:fetch-and-process-the-linked-resource-2
fn fetch_and_process_the_linked_preload_resource(main_thread: &mut MainThread<'_>, link: NodeRef) -> (LinkStep, usize) {
    // https://html.spec.whatwg.org/multipage/semantics.html#processing-the-media-attribute
    // However, if the link is an external resource link, then the media attribute is prescriptive. The user agent must
    // apply the external resource when the media attribute's value matches the environment and the other relevant
    // conditions apply, and must not apply it otherwise.
    // NB: A change to the media attribute then fetches the resource that was not obtained.
    if !media_attribute_matches_environment(main_thread, link) {
        link_core(&link).set(LINK_PRELOAD_NOT_OBTAINED_DUE_TO_MEDIA, true);
        return (LinkStep::FetchNothing, 0);
    }

    (LinkStep::FetchAndProcessPreload, 0)
}

/// The step that ends the fetch and process the linked resource steps for the modulepreload link type for `link`, with
/// its argument.
/// https://html.spec.whatwg.org/multipage/links.html#link-type-modulepreload:fetch-and-process-the-linked-resource
fn fetch_and_process_the_linked_modulepreload_resource(
    main_thread: &mut MainThread<'_>,
    link: NodeRef,
) -> (LinkStep, usize) {
    // However, if the link is an external resource link, then the media attribute is prescriptive. The user agent must
    // apply the external resource when the media attribute's value matches the environment and the other relevant
    // conditions apply, and must not apply it otherwise.
    if !media_attribute_matches_environment(main_thread, link) {
        return (LinkStep::FetchNothing, 0);
    }

    // 1. If el's href attribute's value is the empty string, then return.
    if attribute_is_empty(main_thread, link, ak::fly_string_raw!("href")) {
        return (LinkStep::FetchNothing, 0);
    }

    // 2. Let destination be the current state of el's as attribute, or "script" if it is in no state.
    let destination = {
        let element = as_element(main_thread, link);
        module_preload_destination(
            attribute(element, ak::fly_string_raw!("as")).map_or(Utf16StringUnits::Ascii(&[]), StringField::units),
        )
    };

    // 3. If destination is not a module preload destination, then queue an element task on the networking task source
    //    given el to fire an event named error at el, and return.
    let Some(destination) = destination else {
        return (LinkStep::QueueErrorEventTask, 0);
    };

    (LinkStep::FetchAndProcessModulePreload, destination as usize)
}

/// The step that ends the fetch and process the linked resource steps for the prefetch link type for `link`, with its
/// argument.
/// https://html.spec.whatwg.org/multipage/links.html#link-type-prefetch:fetch-and-process-the-linked-resource-2
fn fetch_and_process_the_linked_prefetch_resource(
    main_thread: &mut MainThread<'_>,
    link: NodeRef,
) -> (LinkStep, usize) {
    // 1. If el's href attribute's value is the empty string, then return.
    if attribute_is_empty(main_thread, link, ak::fly_string_raw!("href")) {
        return (LinkStep::FetchNothing, 0);
    }

    (LinkStep::FetchAndProcessPrefetch, 0)
}

/// Whether `destination` is script-like.
/// https://fetch.spec.whatwg.org/#request-destination-script-like
fn destination_is_script_like(destination: RequestDestination) -> bool {
    // A request's destination is script-like if it is "audioworklet", "paintworklet", "script", "serviceworker",
    // "sharedworker", or "worker".
    matches!(
        destination,
        RequestDestination::AudioWorklet
            | RequestDestination::PaintWorklet
            | RequestDestination::Script
            | RequestDestination::ServiceWorker
            | RequestDestination::SharedWorker
            | RequestDestination::Worker
    )
}

/// Whether the type `type_` matches the destination `destination`, where none stands for the empty string.
/// https://html.spec.whatwg.org/multipage/links.html#match-preload-type
pub fn type_matches_destination(type_: Utf16StringUnits<'_>, destination: Option<RequestDestination>) -> bool {
    // 1. If type is an empty string, then return true.
    if type_.is_empty() {
        return true;
    }

    // 2. If destination is "fetch", then return true.
    // FIXME: Spec issue: "fetch" will have been turned to an empty string by this point.
    let Some(destination) = destination else {
        return true;
    };

    // 3. Let mimeTypeRecord be the result of parsing type.
    // 4. If mimeTypeRecord is failure, then return false.
    let Some(mime_type_record) = MimeType::parse(&code_points(type_)) else {
        return false;
    };
    let essence = mime_type_record.essence();
    let essence_is = |type_: &str, subtype: &str| essence.type_ == type_ && essence.subtype == subtype;

    // FIXME: 5. If mimeTypeRecord is not supported by the user agent, then return false.

    // 6. If any of the following are true:
    //    destination is "audio" or "video", and mimeTypeRecord is an audio or video MIME type;
    //    destination is a script-like destination and mimeTypeRecord is a JavaScript MIME type;
    //    destination is "image" and mimeTypeRecord is an image MIME type;
    //    destination is "font" and mimeTypeRecord is a font MIME type;
    //    destination is "json" and mimeTypeRecord is a JSON MIME type;
    //    destination is "style" and mimeTypeRecord's essence is text/css; or
    //    destination is "track" and mimeTypeRecord's essence is text/vtt,
    //    then return true.
    // 7. Return false.
    (matches!(destination, RequestDestination::Audio | RequestDestination::Video) && essence.is_audio_or_video())
        || (destination_is_script_like(destination) && essence.is_javascript())
        || (destination == RequestDestination::Image && essence.is_image())
        || (destination == RequestDestination::Font && essence.is_font())
        || (destination == RequestDestination::Json && essence.is_json())
        || (destination == RequestDestination::Style && essence_is("text", "css"))
        || (destination == RequestDestination::Track && essence_is("text", "vtt"))
}
