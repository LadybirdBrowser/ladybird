/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface

use core::ffi::c_void;
use std::rc::Rc;

use libjs_rust::api::{
    ForeignCellSlot, Gc, JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS, JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
    JSHostObjectHooks, Object, Realm, RecordedCell, Trace, Vm, utf16_formatted,
};
use liburl_rust::url::{ExcludeFragment, UrlInput};
use liburl_rust::{RustUrl, State, Url, basic_parse_with_state_override};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException};

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_event_target::{DomEventTarget, WindowOrRemoteWindow};
use crate::bindings::dom_node::{dom_exception, hook_exception};
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document::CppDocument;
use crate::html::cross_origin::is_platform_object_same_origin;
use crate::html::dom_string_list::DOMStringList;
use crate::html::environments::{entry_settings_object, incumbent_window};
use crate::html::location_internal_methods::{initialize_location_object, web_html_location_wrapper_hooks};
use crate::html::navigation::{NavigationHistoryBehavior, UserNavigationInvolvement};
use crate::html::scripts::about_blank;
use crate::html::window_or_worker_global_scope::global_scope_object_in;

unsafe extern "C" {
    fn web_html_location_window_active_document(window: *mut c_void) -> *mut c_void;
    fn web_html_location_remote_window_navigable(remote_window: *mut c_void) -> *mut c_void;
    fn web_html_location_navigable_active_document_is_completely_loaded(navigable: *mut c_void) -> bool;
    fn web_html_location_navigate(
        exception: *mut HookException,
        navigable: *mut c_void,
        url: *const RustUrl,
        source_document: *mut c_void,
        history_handling: NavigationHistoryBehavior,
    ) -> bool;
}

/// A RemoteWindow stands for a Window hosted by another process.
#[derive(Trace)]
enum RelevantGlobalObject {
    Window(CppWindow),
    RemoteWindow(CppCell),
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#location
#[derive(Trace)]
pub(crate) struct Location {
    relevant_global_object: RelevantGlobalObject,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-location-empty-domstringlist
    empty_dom_string_list: RecordedCell<Option<Ref<DOMStringList>>>,

    /// [[CrossOriginPropertyDescriptorMap]], an HTML::CrossOriginPropertyDescriptorMap that its first use creates.
    pub(crate) cross_origin_property_descriptor_map: ForeignCellSlot,
}

impl Wrappable for Location {
    const WRAPPER_HOOKS: Option<&'static JSHostObjectHooks> = Some(&web_html_location_wrapper_hooks);
    const EXTRA_WRAPPER_FLAGS: u32 =
        JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE;

    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        match &self.relevant_global_object {
            RelevantGlobalObject::Window(window) => Some(window.realm()),
            RelevantGlobalObject::RemoteWindow(_) => None,
        }
    }

    fn initialize_wrapper(vm: &Vm, wrapper: Gc<Object>) {
        initialize_location_object(vm, wrapper);
    }
}

impl Location {
    fn create(vm: &Vm, relevant_global_object: RelevantGlobalObject) -> Ref<Self> {
        allocate(vm, |_| Self {
            relevant_global_object,
            empty_dom_string_list: RecordedCell::new(None),
            cross_origin_property_descriptor_map: ForeignCellSlot::empty(),
        })
    }

    pub(crate) fn of_window(vm: &Vm, window: CppWindow) -> Ref<Self> {
        global_scope_object_in(
            vm,
            window.realm(),
            |objects| &objects.location,
            || Self::create(vm, RelevantGlobalObject::Window(window)),
        )
    }

    /// IsPlatformObjectSameOrigin(O), for the Location.
    pub(crate) fn is_platform_object_same_origin(&self) -> bool {
        is_platform_object_same_origin(match &self.relevant_global_object {
            RelevantGlobalObject::Window(window) => WindowOrRemoteWindow::Window(DomEventTarget::of_window(window)),
            RelevantGlobalObject::RemoteWindow(window) => WindowOrRemoteWindow::RemoteWindow(window.non_null()),
        })
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#relevant-document
    fn relevant_document(&self) -> Option<CppDocument> {
        // A Location object has an associated relevant Document, which is its relevant global object's browsing context's
        // active document, if this Location object's relevant global object's browsing context is non-null, and null
        // otherwise.
        let RelevantGlobalObject::Window(window) = &self.relevant_global_object else {
            unreachable!("the security check lets no member that needs the Document run on a cross-origin Location");
        };
        // SAFETY: The Window is live, and LibWeb returns null or a live Document.
        let document = unsafe { web_html_location_window_active_document(window.as_ptr()) };
        // SAFETY: As above.
        (!document.is_null()).then(|| unsafe { CppDocument::from_raw(document) })
    }

    fn remote_navigable(remote_window: &CppCell) -> Option<CppCell> {
        // SAFETY: The RemoteWindow is live, and LibWeb returns null or its live navigable.
        let navigable = unsafe { web_html_location_remote_window_navigable(remote_window.as_ptr()) };
        // SAFETY: As above.
        (!navigable.is_null()).then(|| unsafe { CppCell::from_raw(navigable) })
    }

    fn has_relevant_document(&self) -> bool {
        match &self.relevant_global_object {
            RelevantGlobalObject::Window(_) => self.relevant_document().is_some(),
            // NB: A relevant global object hosted by another process has a browsing context, and so a relevant Document,
            //     exactly while it has a navigable.
            RelevantGlobalObject::RemoteWindow(remote_window) => Self::remote_navigable(remote_window).is_some(),
        }
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-location-url
    fn url(&self) -> Rc<Url> {
        // A Location object has an associated url, which is this Location object's relevant Document's URL, if this
        // Location object's relevant Document is non-null, and about:blank otherwise.
        self.relevant_document()
            .map_or_else(|| Rc::new(about_blank()), |document| document.shared_url())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#location-object-navigate
    fn navigate(&self, vm: &Vm, url: &Url, mut history_handling: NavigationHistoryBehavior) -> WebIdlResult<()> {
        // 1. Let navigable be location's relevant global object's navigable.
        // INTEROP: Other browsers keep a window reused from an initial about:blank with the about:blank until the new
        //          document commits, so its Location navigates the about:blank's navigable. Take the relevant Document's.
        // FIXME: Associate a reused window with the new document when it is made active, not when it is created, which
        //        leaves the window without a navigable meanwhile.
        let navigable = match &self.relevant_global_object {
            RelevantGlobalObject::Window(_) => self
                .relevant_document()
                .and_then(|document| document.navigable())
                .map(|navigable| navigable.as_cell().clone()),
            RelevantGlobalObject::RemoteWindow(remote_window) => Self::remote_navigable(remote_window),
        };
        let Some(navigable) = navigable else {
            return Ok(());
        };

        // 2. Let sourceDocument be the incumbent global object's associated Document.
        let incumbent_global_object = incumbent_window(vm);
        let source_document = incumbent_global_object.associated_document();

        // 3. If location's relevant Document is not yet completely loaded, and the incumbent global object does not have
        //    transient activation, then set historyHandling to "replace".
        // NB: The relevant Document is navigable's active document.
        // SAFETY: The navigable is live.
        let is_completely_loaded =
            unsafe { web_html_location_navigable_active_document_is_completely_loaded(navigable.as_ptr()) };
        if !is_completely_loaded && !incumbent_global_object.has_transient_activation() {
            history_handling = NavigationHistoryBehavior::Replace;
        }

        // 4. Navigate navigable to url using sourceDocument, with exceptionsEnabled set to true and historyHandling set
        //    to historyHandling.
        let url = RustUrl::from_url(url);
        let mut exception = HookException::new();
        // SAFETY: The slot holds no exception, the cells are live, and the URL is lent for the call.
        let completed_normally = unsafe {
            web_html_location_navigate(
                &raw mut exception,
                navigable.as_ptr(),
                &raw const url,
                source_document.as_ptr(),
                history_handling,
            )
        };
        if !completed_normally {
            return Err(hook_exception(vm, &mut exception));
        }
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-href
    pub(crate) fn href(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. Return this's url, serialized.
        Ok(UsvString::from_utf8(self.url().serialize(ExcludeFragment::No)))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-href
    pub(crate) fn set_href(&self, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        if !self.has_relevant_document() {
            return Ok(());
        }

        // 2. Let url be the result of encoding-parsing a URL given the given value, relative to the entry settings object.
        let url = entry_settings_object(cx.vm()).encoding_parse_url(value.as_utf16_string());

        // 3. If url is failure, then throw a "SyntaxError" DOMException.
        let url = url.ok_or_else(|| invalid_url_error(&value))?;

        // 4. Location-object navigate this to url.
        self.navigate(cx.vm(), &url, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-origin
    pub(crate) fn origin(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. Return the serialization of this's url's origin.
        Ok(UsvString::from_utf8(&self.url().origin().serialize()))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-protocol
    pub(crate) fn protocol(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. Return this's url's scheme, followed by ":".
        Ok(UsvString::from_utf8(&format!("{}:", self.url().scheme())))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-protocol
    pub(crate) fn set_protocol(&self, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        let Some(relevant_document) = self.relevant_document() else {
            return Ok(());
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Let copyURL be a copy of this's url.
        let mut copy_url = Url::clone(&self.url());

        // 4. Let possibleFailure be the result of basic URL parsing the given value, followed by ":", with copyURL as url
        //    and scheme start state as state override.
        let mut input = value.to_utf16().into_owned();
        input.push(u16::from(b':'));
        let succeeded =
            basic_parse_with_state_override(UrlInput::Utf16(&input), &mut copy_url, State::SchemeStart, None);

        // 5. If possibleFailure is failure, then throw a "SyntaxError" DOMException.
        if !succeeded {
            return Err(Exception::syntax_error(utf16_formatted(
                "Failed to set protocol. '{}' is an invalid protocol",
                &[value.as_utf16_string()],
            )));
        }

        // 6. If copyURL's scheme is not an HTTP(S) scheme, then terminate these steps.
        if !matches!(copy_url.scheme(), "http" | "https") {
            return Ok(());
        }

        // 7. Location-object navigate this to copyURL.
        self.navigate(cx.vm(), &copy_url, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
    pub(crate) fn host(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. Let url be this's url.
        let url = self.url();

        // 3. If url's host is null, return the empty string.
        let Some(host) = url.serialized_host() else {
            return Ok(UsvString::from_utf8(""));
        };

        // 4. If url's port is null, return url's host, serialized.
        let Some(port) = url.port() else {
            return Ok(UsvString::from_utf8(host));
        };

        // 5. Return url's host, serialized, followed by ":" and url's port, serialized.
        Ok(UsvString::from_utf8(&format!("{host}:{port}")))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-host
    pub(crate) fn set_host(&self, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        let Some(relevant_document) = self.relevant_document() else {
            return Ok(());
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Let copyURL be a copy of this's url.
        let mut copy_url = Url::clone(&self.url());

        // 4. If copyURL has an opaque path, then return.
        if copy_url.has_opaque_path() {
            return Ok(());
        }

        // 5. Basic URL parse the given value, with copyURL as url and host state as state override.
        basic_parse_with_state_override(value.units(), &mut copy_url, State::Host, None);

        // 6. Location-object navigate this to copyURL.
        self.navigate(cx.vm(), &copy_url, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
    pub(crate) fn hostname(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. If this's url's host is null, return the empty string.
        let url = self.url();
        let Some(host) = url.serialized_host() else {
            return Ok(UsvString::from_utf8(""));
        };

        // 3. Return this's url's host, serialized.
        Ok(UsvString::from_utf8(host))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hostname
    pub(crate) fn set_hostname(&self, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        let Some(relevant_document) = self.relevant_document() else {
            return Ok(());
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Let copyURL be a copy of this's url.
        let mut copy_url = Url::clone(&self.url());

        // 4. If copyURL has an opaque path, then return.
        if copy_url.has_opaque_path() {
            return Ok(());
        }

        // 5. Basic URL parse the given value, with copyURL as url and hostname state as state override.
        basic_parse_with_state_override(value.units(), &mut copy_url, State::Hostname, None);

        // 6. Location-object navigate this to copyURL.
        self.navigate(cx.vm(), &copy_url, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
    pub(crate) fn port(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. If this's url's port is null, return the empty string.
        let Some(port) = self.url().port() else {
            return Ok(UsvString::from_utf8(""));
        };

        // 3. Return this's url's port, serialized.
        Ok(UsvString::from_utf8(&port.to_string()))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-port
    pub(crate) fn set_port(&self, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        let Some(relevant_document) = self.relevant_document() else {
            return Ok(());
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Let copyURL be a copy of this's url.
        let mut copy_url = Url::clone(&self.url());

        // 4. If copyURL cannot have a username/password/port, then return.
        if copy_url.cannot_have_a_username_or_password_or_port() {
            return Ok(());
        }

        // 5. If the given value is the empty string, then set copyURL's port to null.
        if value.units().is_empty() {
            copy_url.set_port(None);
        }
        // 6. Otherwise, basic URL parse the given value, with copyURL as url and port state as state override.
        else {
            basic_parse_with_state_override(value.units(), &mut copy_url, State::Port, None);
        }

        // 7. Location-object navigate this to copyURL.
        self.navigate(cx.vm(), &copy_url, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
    pub(crate) fn pathname(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. Return the result of URL path serializing this Location object's url.
        Ok(UsvString::from_utf8(self.url().serialize_path()))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-pathname
    pub(crate) fn set_pathname(&self, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        let Some(relevant_document) = self.relevant_document() else {
            return Ok(());
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Let copyURL be a copy of this's url.
        let mut copy_url = Url::clone(&self.url());

        // 4. If copyURL has an opaque path, then return.
        if copy_url.has_opaque_path() {
            return Ok(());
        }

        // 5. Set copyURL's path to the empty list.
        copy_url.set_path([]);

        // 6. Basic URL parse the given value, with copyURL as url and path start state as state override.
        basic_parse_with_state_override(value.units(), &mut copy_url, State::PathStart, None);

        // 7. Location-object navigate this to copyURL.
        self.navigate(cx.vm(), &copy_url, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
    pub(crate) fn search(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. If this's url's query is either null or the empty string, return the empty string.
        let url = self.url();
        let Some(query) = url.query().filter(|query| !query.is_empty()) else {
            return Ok(UsvString::from_utf8(""));
        };

        // 3. Return "?", followed by this's url's query.
        Ok(UsvString::from_utf8(&format!("?{query}")))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-search
    pub(crate) fn set_search(&self, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        let Some(relevant_document) = self.relevant_document() else {
            return Ok(());
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Let copyURL be a copy of this's url.
        let mut copy_url = Url::clone(&self.url());

        // 4. If the given value is the empty string, set copyURL's query to null.
        if value.units().is_empty() {
            copy_url.set_query(None);
        }
        // 5. Otherwise, run these substeps:
        else {
            // 1. Let input be the given value with a single leading "?" removed, if any.
            let input = value.strip_ascii_prefix(b'?').unwrap_or(value);

            // 2. Set copyURL's query to the empty string.
            copy_url.set_query(Some(""));

            // 3. Basic URL parse input, with copyURL as url and query state as state override.
            basic_parse_with_state_override(input.units(), &mut copy_url, State::Query, None);
        }

        // 6. Location-object navigate this to copyURL.
        self.navigate(cx.vm(), &copy_url, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
    pub(crate) fn hash(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // 1. If this's relevant Document is non-null and its origin is not same origin-domain with the entry settings
        //    object's origin, then throw a "SecurityError" DOMException.
        if let Some(relevant_document) = self.relevant_document() {
            throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;
        }

        // 2. If this's url's fragment is either null or the empty string, return the empty string.
        let url = self.url();
        let Some(fragment) = url.fragment().filter(|fragment| !fragment.is_empty()) else {
            return Ok(UsvString::from_utf8(""));
        };

        // 3. Return "#", followed by this's url's fragment.
        Ok(UsvString::from_utf8(&["#", fragment].concat()))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-hash
    pub(crate) fn set_hash(&self, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        let Some(relevant_document) = self.relevant_document() else {
            return Ok(());
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Let copyURL be a copy of this's url.
        let mut copy_url = Url::clone(&self.url());

        // 4. Let thisURLFragment be copyURL's fragment if it is non-null; otherwise the empty string.
        let this_url_fragment = copy_url.fragment().unwrap_or_default().to_string();

        // 5. Let input be the given value with a single leading "#" removed, if any.
        let input = value.strip_ascii_prefix(b'#').unwrap_or(value);

        // 6. Set copyURL's fragment to the empty string.
        copy_url.set_fragment(Some(""));

        // 7. Basic URL parse input, with copyURL as url and fragment state as state override.
        basic_parse_with_state_override(input.units(), &mut copy_url, State::Fragment, None);

        // 8. If copyURL's fragment is thisURLFragment, then return.
        if copy_url.fragment() == Some(this_url_fragment.as_str()) {
            return Ok(());
        }

        // 9. Location-object navigate this to copyURL.
        self.navigate(cx.vm(), &copy_url, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-assign
    pub(crate) fn assign(&self, cx: &BrandedCallContext<'_>, url: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        let Some(relevant_document) = self.relevant_document() else {
            return Ok(());
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Let urlRecord be the result of encoding-parsing a URL given url, relative to the entry settings object.
        let url_record = entry_settings_object(cx.vm()).encoding_parse_url(url.as_utf16_string());

        // 4. If urlRecord is failure, then throw a "SyntaxError" DOMException.
        let url_record = url_record.ok_or_else(|| invalid_url_error(&url))?;

        // 5. Location-object navigate this to urlRecord.
        self.navigate(cx.vm(), &url_record, NavigationHistoryBehavior::Auto)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-replace
    pub(crate) fn replace(&self, cx: &BrandedCallContext<'_>, url: UsvString) -> WebIdlResult<()> {
        // 1. If this's relevant Document is null, then return.
        if !self.has_relevant_document() {
            return Ok(());
        }

        // 2. Let urlRecord be the result of encoding-parsing a URL given url, relative to the entry settings object.
        let url_record = entry_settings_object(cx.vm()).encoding_parse_url(url.as_utf16_string());

        // 3. If urlRecord is failure, then throw a "SyntaxError" DOMException.
        let url_record = url_record.ok_or_else(|| invalid_url_error(&url))?;

        // 4. Location-object navigate this to urlRecord given "replace".
        self.navigate(cx.vm(), &url_record, NavigationHistoryBehavior::Replace)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-reload
    pub(crate) fn reload(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // 1. Let document be this's relevant Document.
        // 2. If document is null, then return.
        let Some(document) = self.relevant_document() else {
            return Ok(());
        };

        // 3. If document's origin is not same origin-domain with the entry settings object's origin, then throw a
        //    "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &document)?;

        // 4. Reload document's node navigable.
        if let Some(navigable) = document.navigable() {
            navigable.reload(cx.vm(), None, UserNavigationInvolvement::None, None);
        }

        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location-ancestororigins
    pub(crate) fn ancestor_origins(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMStringList>> {
        // 1. If this's relevant Document is null, then return this's empty DOMStringList.
        // INTEROP: Browsers discard the navigables of a removed navigable container right away, while the spec only
        //          destroys their documents in a later task. So we treat the relevant Document of a navigable in a
        //          destroyed subtree as null, except while it is being unloaded, as Window's top and parent getters do.
        let has_been_discarded = |document: &CppDocument| {
            document
                .navigable()
                .is_some_and(|navigable| navigable.is_in_a_destroyed_subtree())
                && dom_bindings::document_unload_counter(cx, document.cell()) == 0
        };
        let Some(relevant_document) = self
            .relevant_document()
            .filter(|document| !has_been_discarded(document))
        else {
            let empty_dom_string_list = self
                .empty_dom_string_list
                .get()
                .unwrap_or_else(|| DOMStringList::create(cx.vm(), Vec::new()));
            self.empty_dom_string_list.set(Some(empty_dom_string_list));
            return Ok(empty_dom_string_list);
        };

        // 2. If this's relevant Document's origin is not same origin-domain with the entry settings object's origin, then
        //    throw a "SecurityError" DOMException.
        throw_if_not_same_origin_domain_with_entry_settings_object(cx.vm(), &relevant_document)?;

        // 3. Assert: this's relevant Document's ancestor origins list is not null.
        // 4. Otherwise, return this's relevant Document's ancestor origins list.
        Ok(relevant_document
            .ancestor_origins_list()
            .expect("the relevant Document's ancestor origins list is not null"))
    }
}

fn throw_if_not_same_origin_domain_with_entry_settings_object(vm: &Vm, document: &CppDocument) -> WebIdlResult<()> {
    let entry_settings_object = entry_settings_object(vm);

    // OPTIMIZATION: The origin of a Window's settings object is the origin of its associated Document, and every origin is
    //               same origin-domain with itself, so skip copying the origins when both belong to one Document.
    let is_document_of_entry_settings_object = window_from_global_object(entry_settings_object.global_object())
        .is_some_and(|window| window.associated_document().as_ptr() == document.as_ptr());

    if is_document_of_entry_settings_object || document.origin().is_same_origin_domain(&entry_settings_object.origin())
    {
        return Ok(());
    }
    Err(dom_exception(
        "SecurityError",
        "Location's relevant document is not same origin-domain with the entry settings object's origin",
    ))
}

fn invalid_url_error(url: &UsvString) -> Exception {
    Exception::syntax_error(utf16_formatted("Invalid URL '{}'", &[url.as_utf16_string()]))
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_html_location_create(remote_window: &LentCppCell<cpp_class::RemoteWindow>) -> *mut c_void {
    let relevant_global_object = RelevantGlobalObject::RemoteWindow(CppCell::from_lent(remote_window));
    cell_into_abi(Location::create(remote_window.vm(), relevant_global_object))
}
