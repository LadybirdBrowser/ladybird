/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The elements that create hyperlinks: the a and area elements, which include HTMLHyperlinkElementUtils, and the SVG
//! and MathML a elements, which include HyperlinkElementUtils. Each has a url, which the members of the mixins read and
//! write, and activation behavior that follows or downloads the hyperlink.
//! https://html.spec.whatwg.org/multipage/links.html#api-for-a-and-area-elements
//!
//! The a and area elements keep their url and their relList DOMTokenList in a payload. The SVG and MathML a elements,
//! which are rare, keep their url in the rare extras of the node, as their classes have no payload that Rust defines.

use crate::dom::entry_node::EntryNode;
use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16StringUnits;
use libgc_api::Trace;
use liburl_rust::BasicParseOptions;
use liburl_rust::RustUrl;
use liburl_rust::State;
use liburl_rust::Url;
use liburl_rust::basic_parse;
use liburl_rust::origin::Origin;
use liburl_rust::url::ExcludeFragment;
use liburl_rust::url::UrlInput;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;
use smallvec::SmallVec;

use crate::dom::attributes::changed_attribute_value;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element::Element;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::event::EventRef;
use crate::dom::hooks;
use crate::dom::hooks::TokenListAttribute;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_interface::string_replace_all;
use crate::dom::node_ref::{NodeRef, RawNodeRef, RawNullableNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::queries::descendant_text_content;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::trace::WrappableMember;
use crate::dom::tree::for_each_shadow_including_descendant;
use crate::html::focus::is_html_element_focusable;
use crate::html::focus::meets_focusable_area_rendering_requirements;
use crate::html::hover_link::update_hover_link;
use crate::html::image::referrer_policy_attribute_state;
use crate::html::microsyntaxes::code_units;
use crate::html::microsyntaxes::parse_list_of_floating_point_numbers;
use crate::html::navigable::{
    ActivateTab, NavigateParams, ReceiveLentValue, UserNavigationInvolvement, navigate, receive_from, receive_origin,
};
use crate::html::navigable_container::node_navigable;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::layout::node_data::NodeSlotId;
use crate::layout::row_reads::RowIdentities;
use crate::painting::image_map_areas::{AreaCoverage, AreaShape, PublishedImageMapArea};
use crate::painting::paint_changes::publish_image_map_areas;
use crate::render_state::BegunRead;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

unsafe extern "C" {
    /// The first base element with a target attribute in tree order, or null.
    fn web_dom_document_first_base_element_with_target(document: RawNodeRef) -> RawNullableNodeRef;
    /// Calls `receive` with the origin of the environment of the blob URL entry of `url`, a URL::FFI::RustUrl, if it has
    /// one.
    fn web_dom_document_blob_url_entry_origin(
        document: RawNodeRef,
        url: *const c_void,
        context: *mut c_void,
        receive: ReceiveLentValue,
    );
    /// Calls `receive` with the top-level origin of the relevant settings object of `element`, if it has one.
    fn web_dom_element_top_level_origin(element: RawNodeRef, context: *mut c_void, receive: ReceiveLentValue);
    /// The bits of the active sandboxing flag set.
    fn web_dom_document_active_sandboxing_flag_set(document: RawNodeRef) -> u32;
    /// Fires a download request navigate event at the navigation API of the relevant global object of `source_element`,
    /// and returns whether to continue. `url` is a URL::FFI::RustUrl, and `filename` the raw word of a string.
    fn web_html_fire_a_download_request_navigate_event(
        source_element: RawNodeRef,
        url: *const c_void,
        user_involvement: UserNavigationInvolvement,
        filename: usize,
    ) -> bool;
    /// Asks the Hub process to download `url`, a URL::FFI::RustUrl. `proposed_filename` is the raw word of a string, or
    /// 0, and `referrer_policy` a ReferrerPolicy::ReferrerPolicy.
    fn web_dom_document_request_hyperlink_download(
        document: RawNodeRef,
        url: *const c_void,
        proposed_filename: usize,
        referrer_policy: usize,
    );
}

/// The raw word of the interned string of the href attribute.
const HREF: BorrowedString<'static> = BorrowedString::constant("href");
/// The raw word of the interned string of the xlink prefix.
const XLINK: BorrowedString<'static> = BorrowedString::constant("xlink");
/// https://infra.spec.whatwg.org/#xlink-namespace
pub(crate) const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// The url of an element that creates hyperlinks, and whether setting it invalidates style.
pub(crate) struct HyperlinkUrl {
    /// https://html.spec.whatwg.org/multipage/links.html#concept-hyperlink-url
    url: UnsafeCell<Option<Url>>,
    /// Whether setting the url invalidates the style of the element where the url changes, which it does but for the
    /// first time after the href content attribute changed, as that change invalidated it already.
    invalidates_style_after_url_change: Cell<bool>,
}

impl Default for HyperlinkUrl {
    fn default() -> Self {
        Self {
            url: UnsafeCell::new(None),
            invalidates_style_after_url_change: Cell::new(true),
        }
    }
}

impl HyperlinkUrl {
    /// The url, read until the next change to it.
    fn get(&self) -> Option<&Url> {
        // SAFETY: Nothing writes the url while a reference to it is held, see set() and with_url().
        unsafe { (*self.url.get()).as_ref() }
    }

    /// Sets the url to `url`, and returns what it was.
    fn replace(&self, url: Option<Url>) -> Option<Url> {
        // SAFETY: No reference from get() lives across a change to the url.
        unsafe { core::ptr::replace(self.url.get(), url) }
    }

    /// Runs `steps` with the url, which they can change, unless it is null.
    fn with_url<R>(&self, steps: impl FnOnce(&mut Url) -> R) -> Option<R> {
        // SAFETY: No reference from get() lives across a change to the url, and the steps run no script.
        unsafe { (*self.url.get()).as_mut() }.map(steps)
    }
}

/// The url of an SVG or MathML a element, which its node keeps in its rare extras from the first time it sets it.
pub(crate) type HyperlinkUrlField = OnceCell<Box<HyperlinkUrl>>;

/// The state of an a or area element.
#[derive(Trace)]
#[repr(C)]
pub struct HyperlinkCore {
    /// The DOMTokenList that the relList IDL attribute returns, which reflects the rel content attribute, from the
    /// first time it is asked for.
    rel_list: WrappableMember,
    #[gc(untraced = "a URL holds no cells")]
    url: HyperlinkUrl,
}

impl HyperlinkCore {
    #[inline(always)]
    fn new() -> Self {
        Self {
            rel_list: WrappableMember::null(),
            url: HyperlinkUrl::default(),
        }
    }
}

/// The state of an a element.
#[derive(Trace)]
#[repr(C)]
pub struct AnchorCore {
    hyperlink: HyperlinkCore,
}

impl RustPayload for AnchorCore {
    const NAME: &'static str = "HTMLAnchorElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            hyperlink: HyperlinkCore::new(),
        }
    }

    /// Frees the url, as LibGC destroys the element.
    fn release(&self) {
        drop(self.hyperlink.url.replace(None));
    }
}

/// The state of an area element.
#[derive(Trace)]
#[repr(C)]
pub struct AreaCore {
    hyperlink: HyperlinkCore,
}

impl RustPayload for AreaCore {
    const NAME: &'static str = "HTMLAreaElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            hyperlink: HyperlinkCore::new(),
        }
    }

    /// Frees the url, as LibGC destroys the element.
    fn release(&self) {
        drop(self.hyperlink.url.replace(None));
    }
}

/// The class of the a elements, whose state is an AnchorCore.
pub(crate) static ANCHOR_PAYLOAD: PayloadClass = payload_class::<AnchorCore>();

/// The class of the area elements, whose state is an AreaCore.
pub(crate) static AREA_PAYLOAD: PayloadClass = payload_class::<AreaCore>();

/// The state of `element`, an a or area element.
#[inline(always)]
fn hyperlink_core<'a>(element: NodeRef) -> &'a HyperlinkCore {
    let core: *const HyperlinkCore = match element.class_id() {
        // SAFETY: The payload of an a element is an AnchorCore.
        NodeClassId::HTMLAnchorElement => unsafe { &raw const element.payload::<AnchorCore>().hyperlink },
        // SAFETY: The payload of an area element is an AreaCore.
        NodeClassId::HTMLAreaElement => unsafe { &raw const element.payload::<AreaCore>().hyperlink },
        _ => unreachable!("only a and area elements keep a HyperlinkCore"),
    };
    // SAFETY: The payload lives as long as the element, which the caller keeps alive while it reads the state.
    unsafe { &*core }
}

/// The url state of `element`, an element that creates hyperlinks, if it has any yet.
fn hyperlink_url<'a>(element: NodeRef) -> Option<&'a HyperlinkUrl> {
    match element.class_id() {
        NodeClassId::HTMLAnchorElement | NodeClassId::HTMLAreaElement => Some(&hyperlink_core(element).url),
        _ => rare_extras(element)?.rarer()?.hyperlink_url.get().map(|url| &**url),
    }
}

/// The url state of `element`, an element that creates hyperlinks, which an SVG or MathML a element is given here if it
/// has none yet.
fn ensure_hyperlink_url<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a HyperlinkUrl {
    match element.class_id() {
        NodeClassId::HTMLAnchorElement | NodeClassId::HTMLAreaElement => &hyperlink_core(element).url,
        _ => ensure_rare_extras(main_thread, element)
            .ensure_rarer()
            .hyperlink_url
            .get_or_init(Box::default),
    }
}

/// `string`, a serialization of a URL or a part of one, which is ASCII, as a string of the DOM.
fn dom_string(string: &str) -> ak::Utf16String {
    ak::Utf16String::from_ascii(string.as_bytes())
}

/// `prefix` followed by `string`, a part of the serialization of a URL, which is ASCII.
fn dom_string_with_prefix(prefix: u8, string: &str) -> ak::Utf16String {
    ak::Utf16String::from_ascii_with(string.len() + 1, |units| {
        units[0] = prefix;
        units[1..].copy_from_slice(string.as_bytes());
    })
}

/// The element of `element`, a node that is an element.
pub(crate) fn as_element<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Element<'a> {
    element
        .read(main_thread)
        .as_element()
        .expect("an element that creates hyperlinks is an element")
}

/// The value of the xlink:href attribute of `element`, its href attribute in the XLink namespace.
pub(crate) fn xlink_href_value(element: Element<'_>) -> Option<&StringField> {
    element
        .attributes()
        .iter()
        .find(|attribute| {
            attribute
                .name()
                .namespace()
                .is_some_and(|namespace| namespace.raw_identity() == crate::namespace::XLINK.raw_identity())
                && attribute.name().local_name().raw_identity() == ak::fly_string_raw!("href")
        })
        .map(|attribute| attribute.value())
}

/// The value of the href attribute of `element`, or of its xlink:href attribute if it has none.
pub(crate) fn href_or_xlink_href_value(element: Element<'_>) -> Option<&StringField> {
    attribute_in_no_namespace(element, ak::fly_string_raw!("href")).or_else(|| xlink_href_value(element))
}

/// The href that the SVG element `element` has after its href attribute `name` changed, or None if the change is ignored.
// https://svgwg.org/svg2-draft/linking.html#XLinkRefAttrs
pub(crate) fn svg_href_after_change(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
) -> Option<Option<ak::Utf16String>> {
    // For backwards compatibility, elements with an ‘href’ attribute also recognize an ‘href’ attribute in the XLink
    // namespace. When the ‘href’ attribute is present in both the XLink namespace and without a namespace, the value of
    // the attribute without a namespace shall be used. The attribute in the XLink namespace shall be ignored.
    let element_view = as_element(main_thread, element);
    let Some(namespace) = name.namespace() else {
        return Some(href_or_xlink_href_value(element_view).map(|value| value.to_utf16_string()));
    };
    if namespace.raw_identity() == crate::namespace::XLINK.raw_identity()
        && attribute_in_no_namespace(element_view, ak::fly_string_raw!("href")).is_some()
    {
        return None;
    }
    Some(changed_attribute_value(main_thread, element, name, |value| {
        value.to_utf16_string()
    }))
}

/// The value of the attribute of `element` that its url comes from: its href attribute, or for an SVG a element without
/// one, its xlink:href attribute.
pub(crate) fn href_value<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a StringField> {
    let element_view = as_element(main_thread, element);
    if element.class_id() != NodeClassId::SVGAElement {
        return attribute_in_no_namespace(element_view, ak::fly_string_raw!("href"));
    }
    // AD-HOC: The URL of an SVG a element comes from its href attribute, or from the deprecated xlink:href attribute if
    //         href is absent, so that the HyperlinkElementUtils members agree with the link the element follows.
    href_or_xlink_href_value(element_view)
}

/// Whether `element` has an href attribute, which an a or area element needs to create a hyperlink.
fn has_href_attribute(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    attribute_in_no_namespace(as_element(main_thread, element), ak::fly_string_raw!("href")).is_some()
}

/// https://html.spec.whatwg.org/multipage/links.html#concept-hyperlink-url-set
fn set_the_url(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let state = ensure_hyperlink_url(main_thread, element);
    let invalidates_style = state.invalidates_style_after_url_change.replace(true);

    // 1. Set this element's url to null.
    let old_url = state.replace(None);

    // 2. If this element's href content attribute is absent, then return.
    // 3. Let url be the result of encoding-parsing a URL given this element's href content attribute's value, relative
    //    to this element's node document.
    let url =
        href_value(main_thread, element).and_then(|href| element.document_object().encoding_parse_url(href.units()));

    // 4. If url is not failure, then set this element's url to url.
    if let Some(url) = url {
        state.replace(Some(url));
    }

    // NB: Whether the element matches :local-link can follow its url.
    if invalidates_style && state.get() != old_url.as_ref() {
        hooks::hyperlink_state_changed(main_thread, element);
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#reinitialise-url
fn reinitialize_url(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. If the element's url is non-null, its scheme is "blob", and it has an opaque path, then terminate these steps.
    if hyperlink_url(element)
        .and_then(HyperlinkUrl::get)
        .is_some_and(|url| url.scheme() == "blob" && url.has_opaque_path())
    {
        return;
    }

    // 2. Set the url.
    set_the_url(main_thread, element);
}

/// The url of `element`, an element that creates hyperlinks, once it is reinitialized, which is read until the next
/// change to it.
fn reinitialized_url<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<&'a Url> {
    reinitialize_url(main_thread, element);
    hyperlink_url(element)?.get()
}

/// https://html.spec.whatwg.org/multipage/links.html#update-href
fn update_href(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let serialized = dom_string(
        hyperlink_url(element)
            .and_then(HyperlinkUrl::get)
            .expect("only an element with a url updates its href")
            .serialize(ExcludeFragment::No),
    );
    // AD-HOC: Updating the href of an SVG a element writes to the href attribute, unless only the deprecated xlink:href
    //         attribute is present, in which case that attribute is written instead.
    if element.class_id() == NodeClassId::SVGAElement {
        let element_view = as_element(main_thread, element);
        if attribute_in_no_namespace(element_view, ak::fly_string_raw!("href")).is_none()
            && xlink_href_value(element_view).is_some()
        {
            set_an_attribute_value(
                main_thread,
                element,
                HREF,
                serialized,
                Some(XLINK),
                Some(BorrowedString::of(&crate::namespace::XLINK)),
            );
            return;
        }
    }
    // To update href for an HTMLAnchorElement or HTMLAreaElement element, set the element's href content attribute's
    // value to the element's url, serialized.
    set_an_attribute_value(main_thread, element, HREF, serialized, None, None);
}

/// The steps for a change to the attribute of `element` that its url comes from: its url is null until it is set again,
/// and its style and the link the page reports while it is hovered follow the attribute.
pub(crate) fn href_attribute_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // NB: An SVG or MathML a element without url state has a null url, and invalidating style as its url is next set
    //     only repeats what this does.
    if let Some(state) = hyperlink_url(element) {
        drop(state.replace(None));
        state.invalidates_style_after_url_change.set(false);
    }
    update_hover_link(main_thread, element);
    hooks::hyperlink_state_changed(main_thread, element);
}

/// Runs `steps` with the url of `element`, an element that creates hyperlinks, once it is reinitialized, unless it is
/// null, then updates its href where they say so.
fn change_url(main_thread: &mut MainThread<'_>, element: NodeRef, steps: impl FnOnce(&mut Url) -> bool) {
    // 1. Reinitialize url.
    reinitialize_url(main_thread, element);

    // 2. Let url be this element's url.
    // 3. If url is null, ..., then return.
    let Some(update) = hyperlink_url(element).and_then(|state| state.with_url(steps)) else {
        return;
    };

    // N. Update href.
    if update {
        update_href(main_thread, element);
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-href
pub(crate) fn href(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    if let Some(url) = reinitialized_url(main_thread, element) {
        // 5. Return url, serialized.
        return dom_string(url.serialize(ExcludeFragment::No));
    }

    // 3. If url is null and this element has no href content attribute, return the empty string.
    // 4. Otherwise, if url is null, return this element's href content attribute's value.
    attribute_in_no_namespace(as_element(main_thread, element), ak::fly_string_raw!("href"))
        .map(StringField::to_utf16_string)
        .unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-href
pub(crate) fn set_href(main_thread: &mut MainThread<'_>, element: NodeRef, value: ak::Utf16String) {
    // The href attribute's setter must set this element's href content attribute's value to the given value.
    set_an_attribute_value(main_thread, element, HREF, value, None, None);
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-origin
pub(crate) fn origin(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. If this's url is null, return the empty string.
    // 3. Return the serialization of this's url's origin.
    let Some(url) = reinitialized_url(main_thread, element) else {
        return ak::Utf16String::default();
    };
    dom_string(&url.origin().serialize())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-protocol
pub(crate) fn protocol(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. If this element's url is null, return ":".
    // 3. Return this element's url's scheme, followed by ":".
    scheme_followed_by_colon(reinitialized_url(main_thread, element).map_or("", Url::scheme))
}

/// `scheme` followed by ":".
fn scheme_followed_by_colon(scheme: &str) -> ak::Utf16String {
    ak::Utf16String::from_ascii_with(scheme.len() + 1, |units| {
        units[..scheme.len()].copy_from_slice(scheme.as_bytes());
        units[scheme.len()] = b':';
    })
}

/// Basic URL parses `value`, followed by ":", with `url` as url and scheme start state as state override, and returns
/// whether that did not result in failure.
fn basic_parse_scheme(url: &mut Url, value: Utf16StringUnits<'_>) -> bool {
    let mut input: SmallVec<[u16; 32]> = SmallVec::new();
    match value {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            input.extend(units.iter().map(|&unit| u16::from(unit)));
        }
        Utf16StringUnits::Utf16(units) => input.extend_from_slice(units),
    }
    input.push(u16::from(b':'));
    liburl_rust::basic_parse_with_state_override(UrlInput::Utf16(&input), url, State::SchemeStart, None)
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-protocol
pub(crate) fn set_protocol(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. If this element's url is null, terminate these steps.
    change_url(main_thread, element, |url| {
        // 3. Basic URL parse the given value, followed by ":", with this element's url as url and scheme start state as
        //    state override.
        basic_parse_scheme(url, value.as_units());

        // 4. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-username
pub(crate) fn username(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. If this element's url is null, return the empty string.
    // 3. Return this element's url's username.
    reinitialized_url(main_thread, element)
        .map(|url| dom_string(url.username()))
        .unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-username
pub(crate) fn set_username(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    change_url(main_thread, element, |url| {
        // 3. If url is null or url cannot have a username/password/port, then return.
        if url.cannot_have_a_username_or_password_or_port() {
            return false;
        }

        // 4. Set the username given this’s URL and the given value.
        url.set_username(value.as_units());

        // 5. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-password
pub(crate) fn password(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url is null, then return the empty string.
    // 4. Return url's password.
    reinitialized_url(main_thread, element)
        .map(|url| dom_string(url.password()))
        .unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-password
pub(crate) fn set_password(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    change_url(main_thread, element, |url| {
        // 3. If url is null or url cannot have a username/password/port, then return.
        if url.cannot_have_a_username_or_password_or_port() {
            return false;
        }

        // 4. Set the password, given url and the given value.
        url.set_password(value.as_units());

        // 5. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-host
pub(crate) fn host(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url or url's host is null, return the empty string.
    let Some(url) = reinitialized_url(main_thread, element) else {
        return ak::Utf16String::default();
    };
    let Some(host) = url.serialized_host() else {
        return ak::Utf16String::default();
    };

    // 4. If url's port is null, return url's host, serialized.
    let Some(port) = url.port() else {
        return dom_string(host);
    };

    // 5. Return url's host, serialized, followed by ":" and url's port, serialized.
    let mut host_and_port: SmallVec<[u8; 64]> = SmallVec::new();
    host_and_port.extend_from_slice(host.as_bytes());
    host_and_port.push(b':');
    host_and_port.extend_from_slice(port.to_string().as_bytes());
    ak::Utf16String::from_ascii(&host_and_port)
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-host
pub(crate) fn set_host(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    change_url(main_thread, element, |url| {
        // 3. If url is null or url has an opaque path, then return.
        if url.has_opaque_path() {
            return false;
        }

        // 4. Basic URL parse the given value, with url as url and host state as state override.
        liburl_rust::basic_parse_with_state_override(value.as_units(), url, State::Host, None);

        // 5. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-hostname
pub(crate) fn hostname(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url or url's host is null, return the empty string.
    // 4. Return url's host, serialized.
    reinitialized_url(main_thread, element)
        .and_then(Url::serialized_host)
        .map(dom_string)
        .unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-hostname
pub(crate) fn set_hostname(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    change_url(main_thread, element, |url| {
        // 3. If url is null or url has an opaque path, then return.
        if url.has_opaque_path() {
            return false;
        }

        // 4. Basic URL parse the given value, with url as url and hostname state as state override.
        liburl_rust::basic_parse_with_state_override(value.as_units(), url, State::Hostname, None);

        // 5. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-port
pub(crate) fn port(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url or url's port is null, return the empty string.
    // 4. Return url's port, serialized.
    reinitialized_url(main_thread, element)
        .and_then(Url::port)
        .map(|port| dom_string(&port.to_string()))
        .unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-port
pub(crate) fn set_port(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    change_url(main_thread, element, |url| {
        // 3. If url is null or url cannot have a username/password/port, then return.
        if url.cannot_have_a_username_or_password_or_port() {
            return false;
        }

        // 4. If the given value is the empty string, then set url's port to null.
        if value.is_empty() {
            url.set_port(None);
        }
        // 5. Otherwise, basic URL parse the given value, with url as url and port state as state override.
        else {
            liburl_rust::basic_parse_with_state_override(value.as_units(), url, State::Port, None);
        }

        // 6. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-pathname
pub(crate) fn pathname(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url is null, return the empty string.
    // 4. Return the result of URL path serializing url.
    reinitialized_url(main_thread, element)
        .map(|url| dom_string(url.serialize_path()))
        .unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-pathname
pub(crate) fn set_pathname(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    change_url(main_thread, element, |url| {
        // 3. If url is null or url has an opaque path, then return.
        if url.has_opaque_path() {
            return false;
        }

        // 4. Set url's path to the empty list.
        url.set_path(core::iter::empty());

        // 5. Basic URL parse the given value, with url as url and path start state as state override.
        liburl_rust::basic_parse_with_state_override(value.as_units(), url, State::PathStart, None);

        // 6. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-search
pub(crate) fn search(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url is null, or url's query is either null or the empty string, return the empty string.
    // 4. Return "?", followed by url's query.
    reinitialized_url(main_thread, element)
        .and_then(Url::query)
        .filter(|query| !query.is_empty())
        .map(|query| dom_string_with_prefix(b'?', query))
        .unwrap_or_default()
}

/// The given value with a single leading `prefix` removed, if any.
fn without_leading(units: Utf16StringUnits<'_>, prefix: u8) -> Utf16StringUnits<'_> {
    match units {
        Utf16StringUnits::Ascii(units) if units.first() == Some(&prefix) => Utf16StringUnits::Ascii(&units[1..]),
        Utf16StringUnits::Latin1(units) if units.first() == Some(&prefix) => Utf16StringUnits::Latin1(&units[1..]),
        Utf16StringUnits::Utf16(units) if units.first() == Some(&u16::from(prefix)) => {
            Utf16StringUnits::Utf16(&units[1..])
        }
        units => units,
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-search
pub(crate) fn set_search(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url is null, terminate these steps.
    change_url(main_thread, element, |url| {
        // 4. If the given value is the empty string, set url's query to null.
        if value.is_empty() {
            url.set_query(None);
        }
        // 5. Otherwise:
        else {
            // 1. Let input be the given value with a single leading "?" removed, if any.
            let input = without_leading(value.as_units(), b'?');

            // 2. Set url's query to the empty string.
            url.set_query(Some(""));

            // 3. Basic URL parse input, with null, this element's node document's document's character encoding, url
            //    as url, and query state as state override.
            // FIXME: Pass the character encoding of the element's node document.
            liburl_rust::basic_parse_with_state_override(input, url, State::Query, None);
        }

        // 6. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-hash
pub(crate) fn hash(main_thread: &mut MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url is null, or url's fragment is either null or the empty string, return the empty string.
    // 4. Return "#", followed by url's fragment.
    reinitialized_url(main_thread, element)
        .and_then(Url::fragment)
        .filter(|fragment| !fragment.is_empty())
        .map(|fragment| dom_string_with_prefix(b'#', fragment))
        .unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-hash
pub(crate) fn set_hash(main_thread: &mut MainThread<'_>, element: NodeRef, value: &ak::Utf16String) {
    // 1. Reinitialize url.
    // 2. Let url be this element's url.
    // 3. If url is null, then return.
    change_url(main_thread, element, |url| {
        // 4. If the given value is the empty string, set url's fragment to null.
        if value.is_empty() {
            url.set_fragment(None);
        }
        // 5. Otherwise:
        else {
            // 1. Let input be the given value with a single leading "#" removed, if any.
            let input = without_leading(value.as_units(), b'#');

            // 2. Set url's fragment to the empty string.
            url.set_fragment(Some(""));

            // 3. Basic URL parse input, with url as url and fragment state as state override.
            liburl_rust::basic_parse_with_state_override(input, url, State::Fragment, None);
        }

        // 6. Update href.
        true
    });
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-rellist
/// https://html.spec.whatwg.org/multipage/image-maps.html#dom-area-rellist
pub(crate) fn rel_list(main_thread: &mut MainThread<'_>, element: NodeRef) -> NonNull<c_void> {
    // The IDL attribute relList must reflect the rel content attribute.
    let core = hyperlink_core(element);
    if let Some(list) = core.rel_list.get() {
        return list;
    }
    let list = hooks::create_dom_token_list(main_thread, element, TokenListAttribute::Rel);
    hyperlink_core(element).rel_list.set(list);
    list
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-text
pub(crate) fn text(main_thread: &MainThread<'_>, anchor: NodeRef) -> ak::Utf16String {
    // The text attribute's getter must return this element's descendant text content.
    descendant_text_content(main_thread, anchor)
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-text
pub(crate) fn set_text(main_thread: &mut MainThread<'_>, anchor: NodeRef, value: &ak::Utf16String) {
    // The text attribute's setter must string replace all with the given value within this element.
    let value = BorrowedString::of(value);
    // SAFETY: The list lives for the call.
    unsafe { with_rooted_node_list(|list| string_replace_all(main_thread, anchor, value, list)) };
}

/// The attribute change steps of an SVG a element.
pub(crate) fn svg_a_attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.local_name().raw_identity() == ak::fly_string_raw!("href")
        && name
            .namespace()
            .is_none_or(|namespace| namespace.raw_identity() == crate::namespace::XLINK.raw_identity())
    {
        href_attribute_changed(main_thread, element);
    }
}

/// The attribute change steps of an a or area element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    if name.namespace().is_none() && local_name == ak::fly_string_raw!("href") {
        href_attribute_changed(main_thread, element);
    } else if name.namespace().is_none()
        && local_name == ak::fly_string_raw!("rel")
        && let Some(list) = hyperlink_core(element).rel_list.get()
    {
        hooks::dom_token_list_attribute_changed(main_thread, list);
    }
    if element.class_id() == NodeClassId::HTMLAreaElement
        && (local_name == ak::fly_string_raw!("coords") || local_name == ak::fly_string_raw!("shape"))
    {
        if element.document_core().focused_area() == Some(element) {
            hooks::repaint_images_associated_with_area(main_thread, element);
        }
        element
            .read(main_thread)
            .document_core()
            .set_image_map_areas_need_publication();
    }
}

/// Whether `element` creates a hyperlink: an a, area or MathML a element with an href attribute.
/// https://html.spec.whatwg.org/multipage/links.html#hyperlink
pub(crate) fn creates_a_hyperlink(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // NB: The href attribute on a and area elements is not required; when those elements do not have href attributes
    //     they do not create hyperlinks.
    matches!(
        element.class_id(),
        NodeClassId::HTMLAnchorElement | NodeClassId::HTMLAreaElement | NodeClassId::MathMLAnchorElement
    ) && has_href_attribute(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/links.html#linkTypes
pub(super) fn link_types_include(main_thread: &MainThread<'_>, element: NodeRef, link_type: &str) -> bool {
    let Some(rel) = attribute_in_no_namespace(as_element(main_thread, element), ak::fly_string_raw!("rel")) else {
        return false;
    };
    code_units(rel.units())
        .split(|&unit| is_ascii_whitespace(unit))
        .any(|token| Utf16StringUnits::Utf16(token).eq_ignore_ascii_case(link_type))
}

/// https://html.spec.whatwg.org/multipage/semantics.html#get-an-element's-target
pub(super) fn get_an_elements_target(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    mut target: Option<ak::Utf16String>,
) -> ak::Utf16String {
    let target_attribute = |element: NodeRef| {
        attribute(as_element(main_thread, element), ak::fly_string_raw!("target")).map(StringField::to_utf16_string)
    };

    // 1. If target is null:
    if target.is_none() {
        // 1. If element has a target attribute, then set target to that attribute's value.
        // 2. Otherwise, if element's node document contains a base element with a target attribute, set target to the
        //    value of the target attribute of the first such base element.
        target = target_attribute(element).or_else(|| {
            // SAFETY: The document is live.
            let base = unsafe { web_dom_document_first_base_element_with_target(element.document()) };
            Option::<NodeRef>::from(base).and_then(target_attribute)
        });
    }

    // 2. If target is not null, and contains an ASCII tab or newline and a U+003C (<), then set target to "_blank".
    if target.as_ref().is_some_and(|target| {
        let units = code_units(target.as_units());
        units.iter().any(|&unit| matches!(unit, 0x09 | 0x0A | 0x0D)) && units.contains(&0x3C)
    }) {
        target = Some(dom_string("_blank"));
    }

    // 3. Return target.
    // NB: The callers treat null as the empty string.
    target.unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/links.html#get-an-element's-noopener
pub(super) fn get_an_elements_noopener(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    url: &Url,
    target: &ak::Utf16String,
) -> bool {
    // 1. If element's link types include the noopener or noreferrer keyword, then return true.
    if link_types_include(main_thread, element, "noopener") || link_types_include(main_thread, element, "noreferrer") {
        return true;
    }

    // 2. If element's link types do not include the opener keyword and target is an ASCII case-insensitive match for
    //    "_blank", then return true.
    if !link_types_include(main_thread, element, "opener") && target.as_units().eq_ignore_ascii_case("_blank") {
        return true;
    }

    // 3. If url's blob URL entry is not null:
    //    1. Let blobOrigin be url's blob URL entry's environment's origin.
    let rust_url = RustUrl::from_url(url);
    // SAFETY: The document is live, and the URL lives for the call.
    let blob_origin: Option<Origin> = receive_from(|context| unsafe {
        web_dom_document_blob_url_entry_origin(
            element.document(),
            (&raw const rust_url).cast(),
            context,
            receive_origin,
        );
    });
    if let Some(blob_origin) = blob_origin {
        // 2. Let topLevelOrigin be element's relevant settings object's top-level origin.
        // SAFETY: The element is live.
        let top_level_origin: Origin =
            receive_from(|context| unsafe { web_dom_element_top_level_origin(element, context, receive_origin) })
                .expect("the settings object of a Window has a top-level origin");

        // 3. If blobOrigin is not same site with topLevelOrigin, then return true.
        if !blob_origin.is_same_site(&top_level_origin) {
            return true;
        }
    }

    // 4. Return false.
    false
}

/// https://html.spec.whatwg.org/multipage/links.html#cannot-navigate
pub(super) fn cannot_navigate(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // An element element cannot navigate if any of the following are true:

    // - element's node document is not fully active; or
    if !hooks::is_fully_active(main_thread, element.document()) {
        return true;
    }

    // - element is not an a element and is not connected.
    !matches!(
        element.class_id(),
        NodeClassId::HTMLAnchorElement | NodeClassId::SVGAElement | NodeClassId::MathMLAnchorElement
    ) && !element.is_connected()
}

/// Whether a hyperlink is followed as if it had target="_blank" and rel="noopener", as a popup that script opens is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InNewTopLevelTraversable {
    No,
    InForeground,
    InBackground,
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/links.html#following-hyperlinks-2
fn follow_the_hyperlink(
    main_thread: &mut MainThread<'_>,
    subject: NodeRef,
    hyperlink_suffix: Option<&str>,
    user_involvement: UserNavigationInvolvement,
    in_new_top_level_traversable: InNewTopLevelTraversable,
) {
    // 1. If subject cannot navigate, then return.
    if cannot_navigate(main_thread, subject) {
        return;
    }

    // 2. Let targetAttributeValue be the empty string.
    // 3. If subject is an a or area element, then set targetAttributeValue to the result of getting an element's target
    //    given subject.
    // NB: Every subject is an a, area, SVG a or MathML a element.
    let target_attribute_value = if in_new_top_level_traversable == InNewTopLevelTraversable::No {
        get_an_elements_target(main_thread, subject, None)
    } else {
        dom_string("_blank")
    };

    // 4. Let urlRecord be the result of encoding-parsing a URL given subject's href attribute value, relative to
    //    subject's node document.
    // 5. If urlRecord is failure, then return.
    let Some(url_record) =
        href_value(main_thread, subject).and_then(|href| subject.document_object().encoding_parse_url(href.units()))
    else {
        return;
    };

    // INTEROP: Other browsers do not open a javascript: URL in a new top-level traversable for a link.
    if in_new_top_level_traversable != InNewTopLevelTraversable::No && url_record.scheme() == "javascript" {
        return;
    }

    // 6. Let noopener be the result of getting an element's noopener with subject, urlRecord, and targetAttributeValue.
    let noopener = in_new_top_level_traversable != InNewTopLevelTraversable::No
        || get_an_elements_noopener(main_thread, subject, &url_record, &target_attribute_value);

    // 7. Let targetNavigable be the first return value of applying the rules for choosing a navigable given
    //    targetAttributeValue, subject's node navigable, and noopener.
    // 8. If targetNavigable is null, then return.
    let activate_tab = match in_new_top_level_traversable {
        InNewTopLevelTraversable::InBackground => ActivateTab::No,
        InNewTopLevelTraversable::No | InNewTopLevelTraversable::InForeground => ActivateTab::Yes,
    };
    let Some(target_navigable) = node_navigable(subject)
        .expect("a fully active document has a node navigable")
        .choose_a_navigable(main_thread, &target_attribute_value, noopener, activate_tab)
    else {
        return;
    };

    // 9. Let urlString be the result of applying the URL serializer to urlRecord.
    let mut url_string = url_record.serialize(ExcludeFragment::No).to_owned();

    // 10. If hyperlinkSuffix is non-null, then append it to urlString.
    if let Some(hyperlink_suffix) = hyperlink_suffix {
        url_string.push_str(hyperlink_suffix);
    }

    // 11. Navigate targetNavigable to urlString using subject's node document, with referrerPolicy set to subject's
    //     hyperlink referrer policy, userInvolvement set to userInvolvement, and sourceElement set to subject.
    let url = basic_parse(url_string.as_str(), BasicParseOptions::new()).expect("a serialized URL is valid");
    let params = NavigateParams {
        referrer_policy: hyperlink_referrer_policy(main_thread, subject),
        source_element: Some(subject).into(),
        user_involvement,
        ..NavigateParams::default()
    };
    navigate(main_thread, target_navigable, &url, Some(subject.document()), &params)
        .expect("navigate only throws if exceptionsEnabled is true");
}

/// https://html.spec.whatwg.org/multipage/links.html#hyperlink-referrer-policy
fn hyperlink_referrer_policy(main_thread: &MainThread<'_>, subject: NodeRef) -> usize {
    // 1. If subject's link types includes the noreferrer keyword, then return "no-referrer".
    if link_types_include(main_thread, subject, "noreferrer") {
        return referrer_policy_attribute_state(Some(Utf16StringUnits::Ascii(b"no-referrer")));
    }

    // 2. Return the current state of subject's referrerpolicy content attribute.
    let value = attribute(as_element(main_thread, subject), ak::fly_string_raw!("referrerpolicy"));
    referrer_policy_attribute_state(value.map(StringField::units))
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/links.html#downloading-hyperlinks
fn download_the_hyperlink(
    main_thread: &mut MainThread<'_>,
    subject: NodeRef,
    hyperlink_suffix: Option<&str>,
    user_involvement: UserNavigationInvolvement,
) {
    // 1. If subject cannot navigate, then return.
    if cannot_navigate(main_thread, subject) {
        return;
    }

    // 2. If subject's node document's active sandboxing flag set has the sandboxed downloads browsing context flag set,
    //    then return.
    // SAFETY: The document is live.
    let sandboxing_flags = unsafe { web_dom_document_active_sandboxing_flag_set(subject.document()) };
    if SandboxingFlagSet::from_bits(sandboxing_flags).contains(SandboxingFlagSet::SANDBOXED_DOWNLOADS) {
        return;
    }

    // 3. Let urlString be the result of encoding-parsing-and-serializing a URL given subject's href attribute value,
    //    relative to subject's node document.
    // 4. If urlString is failure, then return.
    // NB: This keeps the URL record, whose blob URL entry the URL has even once it is revoked.
    let Some(mut url) =
        href_value(main_thread, subject).and_then(|href| subject.document_object().encoding_parse_url(href.units()))
    else {
        return;
    };

    // 5. If hyperlinkSuffix is non-null, then append it to urlString.
    if let Some(hyperlink_suffix) = hyperlink_suffix {
        let url_string = format!("{}{hyperlink_suffix}", url.serialize(ExcludeFragment::No));
        url = basic_parse(url_string.as_str(), BasicParseOptions::new()).expect("a serialized URL is valid");
    }

    // 6. Let referrerPolicy be subject's hyperlink referrer policy.
    let referrer_policy = hyperlink_referrer_policy(main_thread, subject);

    // NB: The download attribute is read once here, before any script can run, so the proposed filename used when
    //     getting the suggested filename reflects its value at the time the download was initiated.
    let download_attribute =
        attribute(as_element(main_thread, subject), ak::fly_string_raw!("download")).map(StringField::to_utf16_string);

    let rust_url = RustUrl::from_url(&url);

    // 7. If userInvolvement is not "browser UI":
    if user_involvement != UserNavigationInvolvement::BrowserUI {
        // 1. Assert: subject has a download attribute.
        // 2. Let navigation be subject's relevant global object's navigation API.
        // 3. Let filename be the value of subject's download attribute.
        let filename = download_attribute.as_ref().expect("subject has a download attribute");

        // 4. Let continue be the result of firing a download request navigate event at navigation with destinationURL
        //    set to urlString, userInvolvement set to userInvolvement, sourceElement set to subject, and filename set
        //    to filename.
        // SAFETY: The element is live, and the URL and the filename live for the call.
        let continue_ = unsafe {
            web_html_fire_a_download_request_navigate_event(
                subject,
                (&raw const rust_url).cast(),
                user_involvement,
                filename.raw_identity(),
            )
        };

        // 5. If continue is false, then return.
        if !continue_ {
            return;
        }

        // 6. Inform the navigation API about aborting navigation given subject's node navigable.
        if let Some(navigable) = node_navigable(subject) {
            navigable.inform_the_navigation_api_about_aborting_navigation(main_thread);
        }
    }

    // NB: Firing the navigate event above runs script, which may have detached this element's document from its
    //     navigable.
    if node_navigable(subject).is_none() {
        return;
    }

    // NB: The Hub process runs the remaining steps.
    // SAFETY: The document is live, and the URL and the filename live for the call.
    unsafe {
        web_dom_document_request_hyperlink_download(
            subject.document(),
            (&raw const rust_url).cast(),
            download_attribute.as_ref().map_or(0, ak::Utf16String::raw_identity),
            referrer_policy,
        );
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#the-tabindex-attribute:the-a-element
pub(crate) fn is_anchor_focusable(main_thread: &mut MainThread<'_>, anchor: NodeRef) -> bool {
    // a elements that have an href attribute
    is_html_element_focusable(main_thread, anchor)
        || (has_href_attribute(main_thread, anchor) && meets_focusable_area_rendering_requirements(main_thread, anchor))
}

/// Whether `element`, an element that creates hyperlinks, has activation behavior: an a, area or MathML a element has
/// it where it creates a hyperlink, and an SVG a element always has it.
pub(crate) fn has_activation_behavior(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    element.class_id() == NodeClassId::SVGAElement || has_href_attribute(main_thread, element)
}

/// The activation behavior of an a, area, SVG a or MathML a element.
pub(crate) fn activation_behavior(main_thread: &mut MainThread<'_>, element: NodeRef, event: EventRef, _: bool) {
    let facts = hooks::hyperlink_activation_facts(main_thread, element, event);

    // INTEROP: Browsers do not follow a hyperlink that the user activates while it is being edited.
    if matches!(
        element.class_id(),
        NodeClassId::HTMLAnchorElement | NodeClassId::MathMLAnchorElement
    ) && event.is_trusted()
        && facts.is_editable_or_editing_host
    {
        return;
    }

    activate_the_hyperlink(main_thread, element, event, facts);
}

/// https://html.spec.whatwg.org/multipage/links.html#links-created-by-a-and-area-elements
fn activate_the_hyperlink(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    event: EventRef,
    facts: hooks::HyperlinkActivationFacts,
) {
    // The activation behavior of an a or area element element given an event event is:

    // 1. If element has no href attribute, then return.
    // NB: SVG a elements may create a hyperlink using the deprecated xlink:href attribute.
    if href_value(main_thread, element).is_none() {
        return;
    }

    // AD-HOC: Do not activate the element for clicks of the user with the ctrl/cmd modifier present. This lets the
    //         browser process open the link in a new tab.
    // INTEROP: Other browsers open the link in a new tab for such a click that script dispatched, as a popup that
    //          script opens, so it is followed as if it had target="_blank" and rel="noopener". That tab opens in the
    //          background for the same modifier keys as the user's own click, but only if script of another world
    //          dispatched the click, or the page handles such a click of the user.
    let in_new_top_level_traversable = if !(facts.is_mouse_event && facts.platform_ctrl_key) {
        InNewTopLevelTraversable::No
    } else if facts.opens_in_background_tab {
        InNewTopLevelTraversable::InBackground
    } else {
        InNewTopLevelTraversable::InForeground
    };
    if in_new_top_level_traversable != InNewTopLevelTraversable::No && event.is_trusted() {
        return;
    }

    // 2. Let hyperlinkSuffix be null.
    let mut hyperlink_suffix = None;

    // 3. If element is an a element, and event's target is an img with an ismap attribute specified:
    if element.class_id() == NodeClassId::HTMLAnchorElement
        && event
            .target_node()
            .filter(|target| target.class_id() == NodeClassId::HTMLImageElement)
            .is_some_and(|target| attribute(as_element(main_thread, target), ak::fly_string_raw!("ismap")).is_some())
    {
        // 1. Let x and y be 0.
        // 2. If event's isTrusted attribute is initialized to true, then set x to the distance in CSS pixels from the
        //    left edge of the image to the location of the click, and set y to the distance in CSS pixels from the top
        //    edge of the image to the location of the click.
        let (x, y) = match event.is_trusted() && facts.is_mouse_event {
            true => (facts.offset_x, facts.offset_y),
            false => (0, 0),
        };

        // 3. If x is negative, set x to 0.
        // 4. If y is negative, set y to 0.
        // NB: The offsets are CSS pixels in fixed point, which are clamped before they are truncated to integers.
        let (x, y) = (x.max(0) >> 6, y.max(0) >> 6);

        // 5. Set hyperlinkSuffix to the concatenation of U+003F (?), the value of x expressed as a base-ten integer using
        //    ASCII digits, U+002C (,), and the value of y expressed as a base-ten integer using ASCII digits.
        hyperlink_suffix = Some(format!("?{x},{y}"));
    }

    // 4. Let userInvolvement be event's user navigation involvement.
    let user_involvement = facts.user_involvement;

    // 5. If the user has expressed a preference to download the hyperlink, then set userInvolvement to "browser UI".
    // NOTE: That is, if the user has expressed a specific preference for downloading, this no longer counts as merely
    //       "activation".
    // NB: There is currently no way for the user to express a preference to download a hyperlink at activation time.

    // 6. If element has a download attribute, or if the user has expressed a preference to download the hyperlink,
    //    then download the hyperlink created by element with hyperlinkSuffix set to hyperlinkSuffix and
    //    userInvolvement set to userInvolvement.
    if attribute(as_element(main_thread, element), ak::fly_string_raw!("download")).is_some() {
        download_the_hyperlink(main_thread, element, hyperlink_suffix.as_deref(), user_involvement);
        return;
    }

    // 7. Otherwise, follow the hyperlink created by element with hyperlinkSuffix set to hyperlinkSuffix and
    //    userInvolvement set to userInvolvement.
    follow_the_hyperlink(
        main_thread,
        element,
        hyperlink_suffix.as_deref(),
        user_involvement,
        in_new_top_level_traversable,
    );
}

/// The states of the shape attribute of an area element, in the order painting::image_map_areas::AreaShape::from_raw()
/// reads them.
/// https://html.spec.whatwg.org/multipage/image-maps.html#attr-area-shape
/// The state of the shape attribute of `area`, an area element.
/// https://html.spec.whatwg.org/multipage/image-maps.html#attr-area-shape
fn shape_state(area: Element<'_>) -> AreaShape {
    // The shape attribute is an enumerated attribute with the following keywords and states:
    // circle, circ: Circle state
    // default: Default state
    // poly, polygon: Polygon state
    // rect, rectangle: Rectangle state
    if let Some(shape) = attribute(area, ak::fly_string_raw!("shape")) {
        let shape = shape.units();
        if shape.eq_ignore_ascii_case("circle") || shape.eq_ignore_ascii_case("circ") {
            return AreaShape::Circle;
        }
        if shape.eq_ignore_ascii_case("default") {
            return AreaShape::Default;
        }
        if shape.eq_ignore_ascii_case("poly") || shape.eq_ignore_ascii_case("polygon") {
            return AreaShape::Polygon;
        }
    }

    // The attribute's missing value default and invalid value default are both the rectangle state.
    AreaShape::Rectangle
}

/// Publishes the area elements of the image map `map`, or none where there is no map, onto the row of the image
/// `node`, in tree order: each with its style node, and the shape its shape attribute and coords give it. The image
/// whose map lists an area carries its shape, as an area is never rendered.
/// https://html.spec.whatwg.org/multipage/image-maps.html#image-map-processing-model
///
/// NB: The areas of the map of an image with a box have style nodes.
fn publish_image_map_areas_of_map(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    node: NodeSlotId,
    map: Option<NodeRef>,
) {
    let mut areas = Vec::new();
    if let Some(map) = map {
        // 3. Otherwise, the user agent must collect all the area elements that are descendants of the map. Let areas
        //    be that list.
        let mut current = map.next_in_subtree(map);
        while let Some(node) = current {
            current = node.next_in_subtree(map);
            if node.class_id() != NodeClassId::HTMLAreaElement {
                continue;
            }
            let area = as_element(main_thread, node);
            // 2. Use the rules for parsing a list of floating-point numbers to parse the element's coords attribute,
            //    if it is present, and let the coords list be the result. If the attribute is absent, let the coords
            //    list be the empty list.
            let coords = attribute(area, ak::fly_string_raw!("coords"))
                .map(|value| parse_list_of_floating_point_numbers(&code_units(value.units())))
                .unwrap_or_default();
            let style_node = node
                .read(main_thread)
                .core()
                .style_node_id()
                .expect("the areas of the map of an image with a box have style nodes")
                .raw();
            areas.push(PublishedImageMapArea {
                style_node,
                coverage: AreaCoverage::new(shape_state(area), &coords),
            });
        }
    }
    publish_image_map_areas(host, node, areas);
}

/// Publishes the areas of the image map the img element `img` is associated with onto `node`, the row of its box,
/// where it is associated with one. A row starts out with no areas.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_publish_associated_image_map_areas(
    host: &DocumentHost,
    node: NodeSlotId,
    img: EntryNode<'_>,
) {
    let (main_thread, img) = img.enter();
    if let Some(map) = crate::html::image::associated_map_element(&main_thread, img) {
        publish_image_map_areas_of_map(&main_thread, host, node, Some(map));
    }
}

/// The row of the box of `node`, as of every write `host` made, spending `read`, or none where it has none. It makes no
/// layout node.
pub(crate) fn row_of_box(
    main_thread: &MainThread<'_>,
    identities: &RowIdentities,
    node: NodeRef,
) -> Option<NodeSlotId> {
    let style_node = node.read(main_thread).core().style_node_id()?;
    identities
        .bound_row(style_node)
        .filter(|&row| identities.shell_facts(row).is_some())
}

// Which map an image is associated with is a hash-name reference resolved against the image's root, so any map or area
// of the document can decide any image's areas and there is no smaller funnel than the document. The funnels only mark
// the document, and this runs before the next hit test, after layout, so the association it reads is current and a
// map that gains many areas is walked once. Nearly every page has no image map at all, and never marks it.
/// Publishes the areas of the image maps of the images of `document`, whose host is `host`, onto the rows of their
/// boxes, as of every write the host made, spending `read`, where the document is to publish them again.
///
/// # Safety
///
/// `host` must be the live document host of the live document `document`, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_publish_image_map_areas_if_needed(
    document: EntryNode<'_>,
    host: &DocumentHost,
    read: &BegunRead,
) {
    let (main_thread, document) = document.enter();
    publish_image_map_areas_if_needed(&main_thread, document, host, read);
}

/// See [`rust_html_publish_image_map_areas_if_needed`].
pub(crate) fn publish_image_map_areas_if_needed(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
) {
    if !document
        .read(main_thread)
        .document_core()
        .take_image_map_areas_need_publication()
    {
        return;
    }
    let identities = host.row_identities(read);
    for_each_shadow_including_descendant(document, &mut |node| {
        if node.class_id() != NodeClassId::HTMLImageElement {
            return;
        }
        // NB: Any box an image has answers for its map, including the one it takes when it renders as its alt text.
        if let Some(row) = row_of_box(main_thread, &identities, node) {
            let map = crate::html::image::associated_map_element(main_thread, node);
            publish_image_map_areas_of_map(main_thread, host, row, map);
        }
    });
}

/// The href of `element`, an element that creates hyperlinks, as the href IDL attribute returns it, as a reference to
/// the string that passes to the caller.
/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-href
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_hyperlink_href(element: EntryNode<'_>) -> usize {
    let (mut main_thread, element) = element.enter();
    href(&mut main_thread, element).into_raw()
}

/// The hyperlink referrer policy of `element`, as a ReferrerPolicy::ReferrerPolicy.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_hyperlink_referrer_policy(element: EntryNode<'_>) -> usize {
    let (main_thread, element) = element.enter();
    hyperlink_referrer_policy(&main_thread, element)
}

/// Lends the url of `element`, an element that creates hyperlinks, once it is reinitialized, to `on_url`, with `context`,
/// unless it is null. C++ extracts the origin of the element from it.
/// https://html.spec.whatwg.org/multipage/links.html#api-for-hyperlink-elements:extract-an-origin
///
/// # Safety
///
/// The element must be live, `on_url` must not change the element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_hyperlink_lend_url(
    element: EntryNode<'_>,
    context: *mut c_void,
    on_url: unsafe extern "C" fn(context: *mut c_void, url: *const c_void),
) {
    let (mut main_thread, element) = element.enter();
    if let Some(url) = reinitialized_url(&mut main_thread, element) {
        let url = liburl_rust::RustUrl::from_url(url);
        // SAFETY: The URL lives for the call, and the callback leaves the element as it is.
        unsafe { on_url(context, (&raw const url).cast()) };
    }
}
