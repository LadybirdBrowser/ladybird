/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Document that are implemented in Rust, https://dom.spec.whatwg.org/#interface-document

use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::Arc;

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};
use libjs_rust::api::{MarkedVec, Trace, Value, Vm};
use liburl_rust::origin::{Host, Origin};
use liburl_rust::{FfiOrigin, FfiUrlHost, Url};
use libweb_rust::dom::bindings::{
    self as dom_bindings, AdoptNodeError, CollectionFilter, CreateCDATASectionError, CreateProcessingInstructionError,
    DocumentBodyColor, HookException, RangeCell, SetBodyError,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::editing::exec_command::{self, ExecCommandError, QueryCommand};
use libweb_rust::web_animations::TimelineRecordRef;

use super::document_or_shadow_root::{NodeCollection, node_collection};
use super::fragment_directive::FragmentDirective;
use super::node::node_of;
pub(crate) use super::node::{
    append, child_element_count, first_element_child, get_element_by_id, last_element_child, prepend, replace_children,
};
use super::node_iterator::{NodeFilter, NodeIterator};
use super::tree_walker::TreeWalker;
use crate::animations::animation::AnyAnimation;
use crate::animations::animation_timeline::{AnyAnimationTimeline, timeline_object_of_record};
use crate::animations::document_or_shadow_root;
use crate::animations::document_timeline::DocumentTimeline;
use crate::bindings::callback::CallbackInterfaceObject;
use crate::bindings::conversions::{
    CppInterface, UsvString, to_dom_string, to_unsigned_short, window_proxy_in_realm, window_proxy_object,
};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class, vm_of_cell};
use crate::bindings::dom_node::{
    DomNode, check_validity, dom_exception, hook_exception, kept_collection, validate_and_extract_exception,
    wrapped_cpp_object,
};
use crate::bindings::dom_range::DomRange;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::event_target::{CppEvent, UIEventKind, current_high_resolution_time_of_node_document};
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::{Exception, WebIdlResult};
use crate::css::font_face_set::FontFaceSet;
use crate::dom::custom_event::create_custom_event_for_create_event;
use crate::dom::event::create_event_for_create_event;
use crate::html::before_unload_event::create_before_unload_event_for_create_event;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::drag_event::initialize_drag_event_for_create_event;
use crate::html::exports::create_storage_event_for_create_event;
use crate::html::hash_change_event::create_hash_change_event_for_create_event;
use crate::html::message_event::MessageEvent;
use crate::html::navigable::CppNavigable;
use crate::html::navigator::maximum_touch_points;
use crate::html::sanitizer::{ParseHTMLUnsafeOptions, SetHTMLOptions, SetHTMLUnsafeOptions};
use crate::html::sanitizer_configuration::{
    SanitizerConfiguration, SanitizerOptions, get_a_sanitizer_config_from_options,
};
use crate::html::visibility_state::VisibilityState;
use crate::navigation_timing::performance_navigation_timing::PerformanceNavigationTiming;
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;
use crate::selection::selection::Selection;
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_html_parser_options::{
    SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions, TrustedHTMLParserOptions,
};
use crate::trusted_types::trusted_type_policy::{
    DocumentType, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_input,
    get_trusted_type_compliant_string_for_script,
};
use crate::ui_events::composition_event::initialize_composition_event_for_create_event;
use crate::ui_events::focus_event::initialize_focus_event;
use crate::ui_events::keyboard_event::initialize_keyboard_event_for_create_event;
use crate::ui_events::mouse_event::initialize_mouse_event_for_create_event;
use crate::ui_events::text_event::initialize_text_event_for_create_event;
use crate::ui_events::touch_event::initialize_touch_event_for_create_event;
use crate::ui_events::ui_event::create_ui_event_for_create_event;
use crate::x_path::x_path_expression::XPathExpression;
use crate::x_path::x_path_result::XPathResult;
use crate::x_path::{self, XPathNSResolver};

unsafe extern "C" {
    fn web_dom_document_create_for_constructor(window: *mut c_void) -> *mut c_void;
    fn web_dom_document_create_for_parse_html(settings_object: *mut c_void) -> NonNull<NodeCell>;
    fn web_dom_document_set_origin_for_parse_html(document: &NodeCell, settings_object: *mut c_void);
    /// `configuration` is a reference to a sanitizer configuration that C++ takes, or null.
    fn web_dom_document_parse_html_from_a_string(document: &NodeCell, html: usize, configuration: *const c_void);
    fn web_bindings_is_a_registrable_domain_suffix_of_or_is_equal_to(
        host_suffix_string: usize,
        original_host: *const FfiUrlHost,
    ) -> bool;
    fn web_bindings_document_navigable(document: *mut c_void) -> *mut c_void;
    fn web_bindings_document_window(document: *mut c_void) -> *mut c_void;
    fn web_bindings_document_is_fully_active(document: *mut c_void) -> bool;
    fn web_bindings_document_is_allowed_to_use_feature(document: *mut c_void, feature: u8) -> bool;
    fn web_bindings_document_visibility_state(document: *mut c_void) -> u8;
    fn web_bindings_document_origin(
        document: *mut c_void,
        origin: *mut c_void,
        on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
    );
    fn web_bindings_document_has_focus(document: *mut c_void) -> bool;
    fn web_bindings_document_is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(
        document: *mut c_void,
    ) -> bool;
    fn web_bindings_document_observe_visibility_state(
        document: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void, bool),
    ) -> *mut c_void;
    fn web_bindings_document_has_been_destroyed(document: *mut c_void) -> bool;
    fn web_bindings_document_url(document: *mut c_void) -> liburl_rust::RustUrl;
    fn web_bindings_document_load_timing_info(document: *mut c_void, load_timing_info: *mut DocumentLoadTimingInfo);
    fn web_bindings_document_previous_document_unload_timing(
        document: *mut c_void,
        unload_timing: *mut DocumentUnloadTimingInfo,
    );
    fn web_bindings_document_navigation_timing_entry(document: *mut c_void) -> *mut c_void;
    fn web_bindings_document_set_navigation_timing_entry(document: *mut c_void, entry: *mut c_void);
}

/// https://dom.spec.whatwg.org/#document
#[derive(Clone, Trace)]
pub(crate) struct CppDocument(CppCell);

#[derive(Clone, Trace)]
pub(crate) struct WeakCppDocument(WeakCppCell);

impl WeakCppDocument {
    pub(crate) fn get(&self) -> Option<CppDocument> {
        self.0.get().map(CppDocument)
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#document-load-timing-info
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(crate) struct DocumentLoadTimingInfo {
    pub(crate) navigation_start_time: f64,
    pub(crate) dom_interactive_time: f64,
    pub(crate) dom_content_loaded_event_start_time: f64,
    pub(crate) dom_content_loaded_event_end_time: f64,
    pub(crate) dom_complete_time: f64,
    pub(crate) load_event_start_time: f64,
    pub(crate) load_event_end_time: f64,
    pub(crate) dom_loading_time: f64,
}

/// https://html.spec.whatwg.org/multipage/dom.html#document-unload-timing-info
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(crate) struct DocumentUnloadTimingInfo {
    pub(crate) unload_event_start_time: f64,
    pub(crate) unload_event_end_time: f64,
}

impl CppDocument {
    pub(crate) fn from_lent(document: &LentCppCell<cpp_class::Document>) -> Self {
        Self(CppCell::from_lent(document))
    }

    /// # Safety
    ///
    /// `document` must be a live Document.
    pub(crate) unsafe fn from_raw(document: *mut c_void) -> Self {
        // SAFETY: The caller passes a live Document.
        Self(unsafe { CppCell::from_raw(document) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn downgrade(&self, vm: &Vm) -> WeakCppDocument {
        WeakCppDocument(WeakCppCell::new(vm, &self.0))
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#fully-active
    /// The Window of the document, if it has one.
    pub(crate) fn window(&self) -> Option<CppWindow> {
        // SAFETY: The document is live, and LibWeb returns its live Window, or null.
        let window = unsafe { web_bindings_document_window(self.0.as_ptr()) };
        // SAFETY: The window is live.
        NonNull::new(window).map(|window| unsafe { CppWindow::from_raw(window.as_ptr()) })
    }

    pub(crate) fn is_fully_active(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_bindings_document_is_fully_active(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#allowed-to-use
    pub(crate) fn is_allowed_to_use_feature(&self, feature: PolicyControlledFeature) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_bindings_document_is_allowed_to_use_feature(self.0.as_ptr(), feature as u8) }
    }

    /// https://dom.spec.whatwg.org/#concept-document-origin
    pub(crate) fn origin(&self) -> Origin {
        unsafe extern "C" fn on_origin(origin: *mut c_void, ffi_origin: *const FfiOrigin) {
            // SAFETY: origin is the origin below, and LibWeb lends the origin for the call.
            unsafe { *origin.cast::<Option<Origin>>() = Some((*ffi_origin).to_origin()) };
        }

        let mut origin = None;
        // SAFETY: The Document is live, and the origin outlives the call.
        unsafe { web_bindings_document_origin(self.0.as_ptr(), (&raw mut origin).cast(), on_origin) };
        origin.expect("LibWeb lends the origin")
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
    pub(crate) fn visibility_state(&self) -> VisibilityState {
        // SAFETY: The Document is live.
        match unsafe { web_bindings_document_visibility_state(self.0.as_ptr()) } {
            0 => VisibilityState::Visible,
            1 => VisibilityState::Hidden,
            _ => unreachable!("LibWeb returns a VisibilityState"),
        }
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#fully-active-descendant-of-a-top-level-traversable-with-user-attention
    pub(crate) fn is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe {
            web_bindings_document_is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(
                self.0.as_ptr(),
            )
        }
    }

    /// Calls the steps with the cell and whether the Document is visible whenever its visibility state
    /// changes, for as long as the returned DocumentObserver lives.
    pub(crate) fn observe_visibility_state(
        &self,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void, bool),
    ) -> CppCell {
        // SAFETY: The Document and the cell are live, and LibWeb returns a live DocumentObserver.
        unsafe {
            CppCell::from_raw(web_bindings_document_observe_visibility_state(
                self.0.as_ptr(),
                cell,
                steps,
            ))
        }
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#has-focus-steps
    pub(crate) fn has_focus(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_bindings_document_has_focus(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/document-lifecycle.html#destroy-a-document
    pub(crate) fn has_been_destroyed(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_bindings_document_has_been_destroyed(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#node-navigable
    pub(crate) fn navigable(&self) -> Option<CppNavigable> {
        // SAFETY: The Document is live, and LibWeb returns null or its live node navigable.
        let navigable = unsafe { web_bindings_document_navigable(self.0.as_ptr()) };
        // SAFETY: The navigable is live.
        (!navigable.is_null()).then(|| unsafe { CppNavigable::from_raw(navigable) })
    }

    /// https://dom.spec.whatwg.org/#concept-document-url
    pub(crate) fn url(&self) -> Url {
        // SAFETY: The Document is live, and LibWeb lends its URL, which this copies before the Document can change it.
        unsafe { web_bindings_document_url(self.0.as_ptr()).to_url() }
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#load-timing-info
    pub(crate) fn load_timing_info(&self) -> DocumentLoadTimingInfo {
        let mut load_timing_info = DocumentLoadTimingInfo::default();
        // SAFETY: The Document is live, and LibWeb writes its load timing info.
        unsafe { web_bindings_document_load_timing_info(self.0.as_ptr(), &raw mut load_timing_info) };
        load_timing_info
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#previous-document-unload-timing
    pub(crate) fn previous_document_unload_timing(&self) -> DocumentUnloadTimingInfo {
        let mut unload_timing = DocumentUnloadTimingInfo::default();
        // SAFETY: The Document is live, and LibWeb writes its previous document unload timing.
        unsafe { web_bindings_document_previous_document_unload_timing(self.0.as_ptr(), &raw mut unload_timing) };
        unload_timing
    }

    /// https://w3c.github.io/navigation-timing/#dfn-document-navigation-timing-entry
    pub(crate) fn navigation_timing_entry(&self) -> Option<Ref<PerformanceNavigationTiming>> {
        // SAFETY: The Document is live.
        let entry = unsafe { web_bindings_document_navigation_timing_entry(self.0.as_ptr()) };
        // SAFETY: LibWeb returns null or the cell of the Document's PerformanceNavigationTiming.
        (!entry.is_null()).then(|| unsafe { cell_from_abi(entry) })
    }

    pub(crate) fn set_navigation_timing_entry(&self, entry: Ref<PerformanceNavigationTiming>) {
        // SAFETY: The Document and the entry are live.
        unsafe { web_bindings_document_set_navigation_timing_entry(self.0.as_ptr(), cell_into_abi(entry)) };
    }
}

/// https://html.spec.whatwg.org/multipage/browsers.html#is-a-registrable-domain-suffix-of-or-is-equal-to
pub(crate) fn is_a_registrable_domain_suffix_of_or_is_equal_to(
    host_suffix_string: &Utf16String,
    original_host: &Host,
) -> bool {
    let original_host = FfiUrlHost::new(original_host.kind, &original_host.serialization);
    // SAFETY: The host suffix string and the host are lent for the call.
    unsafe {
        web_bindings_is_a_registrable_domain_suffix_of_or_is_equal_to(
            host_suffix_string.raw_identity(),
            &raw const original_host,
        )
    }
}

/// https://drafts.csswg.org/web-animations-1/#dom-document-timeline
pub(crate) fn timeline(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DocumentTimeline>> {
    // The DocumentTimeline object representing the default document timeline.
    let document = NonNull::from(this.cell()).cast();
    let record = TimelineRecordRef::default_of_document(document);
    let AnyAnimationTimeline::DocumentTimeline(timeline) = timeline_object_of_record(cx.vm(), &record) else {
        unreachable!("the default document timeline is a document timeline");
    };
    Ok(timeline)
}

/// https://drafts.csswg.org/web-animations-1/#dom-documentorshadowroot-getanimations
pub(crate) fn get_animations<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<MarkedVec<'vm, AnyAnimation>> {
    document_or_shadow_root::get_animations(this, cx)
}

/// https://dom.spec.whatwg.org/#dom-document-doctype
#[inline(always)]
pub(crate) fn doctype(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::doctype(this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-document-documentelement
#[inline(always)]
pub(crate) fn document_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::document_element(this.cell()) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-currentscript
pub(crate) fn current_script(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<HTMLOrSVGScriptElement>> {
    // The currentScript attribute, on getting, must return the value to which it was most recently set. When the
    // Document is created, the currentScript must be initialized to null.
    // NB: The engine reads the field itself, without calling the getter, when the script has a main world wrapper.
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(
        unsafe { dom_bindings::document_current_script(this.cell()) }.map(|(script, is_html_script)| {
            if is_html_script {
                HTMLOrSVGScriptElement::HTMLScriptElement(node_of(script))
            } else {
                HTMLOrSVGScriptElement::SVGScriptElement(node_of(script))
            }
        }),
    )
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-dir
pub(crate) fn dir(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(Utf16String::from_utf8(unsafe {
        dom_bindings::document_dir(this.cell())
    }))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-dir
pub(crate) fn set_dir(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { dom_bindings::set_document_dir(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#document.title
pub(crate) fn title(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::document_title(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/dom.html#document.title
pub(crate) fn set_title(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    check_validity(unsafe { dom_bindings::set_document_title(this.cell(), &value) })
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-body
pub(crate) fn body(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::document_body(this.cell()) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-body
pub(crate) fn set_body(this: &DomNode, _: &BrandedCallContext<'_>, value: Option<DomNode>) -> WebIdlResult<()> {
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    match unsafe { dom_bindings::set_document_body(this.cell(), value.as_ref().map(DomNode::cell)) } {
        Ok(()) => Ok(()),
        Err(SetBodyError::NotABodyOrFrameset) => Err(dom_exception(
            "HierarchyRequestError",
            "Invalid document body element, must be 'body' or 'frameset'",
        )),
        Err(SetBodyError::MissingDocumentElement) => {
            Err(dom_exception("HierarchyRequestError", "Missing document element"))
        }
        Err(SetBodyError::Insertion(validity)) => check_validity(validity),
    }
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-fgcolor
pub(crate) fn fg_color(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::document_body_color(this.cell(), DocumentBodyColor::Fg) })
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-fgcolor
pub(crate) fn set_fg_color(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { dom_bindings::set_document_body_color(this.cell(), DocumentBodyColor::Fg, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-linkcolor
pub(crate) fn link_color(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::document_body_color(this.cell(), DocumentBodyColor::Link) })
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-linkcolor
pub(crate) fn set_link_color(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { dom_bindings::set_document_body_color(this.cell(), DocumentBodyColor::Link, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-vlinkcolor
pub(crate) fn vlink_color(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::document_body_color(this.cell(), DocumentBodyColor::Vlink) })
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-vlinkcolor
pub(crate) fn set_vlink_color(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { dom_bindings::set_document_body_color(this.cell(), DocumentBodyColor::Vlink, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-alinkcolor
pub(crate) fn alink_color(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::document_body_color(this.cell(), DocumentBodyColor::Alink) })
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-alinkcolor
pub(crate) fn set_alink_color(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { dom_bindings::set_document_body_color(this.cell(), DocumentBodyColor::Alink, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-bgcolor
pub(crate) fn bg_color(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::document_body_color(this.cell(), DocumentBodyColor::Bg) })
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-bgcolor
pub(crate) fn set_bg_color(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { dom_bindings::set_document_body_color(this.cell(), DocumentBodyColor::Bg, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-clear
pub(crate) fn clear(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Do nothing.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-captureevents
pub(crate) fn capture_events(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Do nothing.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-releaseevents
pub(crate) fn release_events(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Do nothing.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-images
pub(crate) fn images(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The images attribute must return an HTMLCollection rooted at the Document node, whose filter matches only img
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::ImageElements))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-embeds
pub(crate) fn embeds(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The embeds attribute must return an HTMLCollection rooted at the Document node, whose filter matches only embed
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::EmbedElements))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-plugins
pub(crate) fn plugins(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The plugins attribute must return the same object as that returned by the embeds attribute.
    embeds(this, cx)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-links
pub(crate) fn links(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The links attribute must return an HTMLCollection rooted at the Document node, whose filter matches only a
    // elements with href attributes and area elements with href attributes.
    Ok(kept_collection(this, cx, CollectionFilter::LinkElements))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-forms
pub(crate) fn forms(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The forms attribute must return an HTMLCollection rooted at the Document node, whose filter matches only form
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::FormElements))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-scripts
pub(crate) fn scripts(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The scripts attribute must return an HTMLCollection rooted at the Document node, whose filter matches only script
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::ScriptElements))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-anchors
pub(crate) fn anchors(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The anchors attribute must return an HTMLCollection rooted at the Document node, whose filter matches only a
    // elements with name attributes.
    Ok(kept_collection(this, cx, CollectionFilter::NamedAnchorElements))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-applets
pub(crate) fn applets(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // The applets attribute must return an HTMLCollection rooted at the Document node, whose filter matches nothing.
    Ok(kept_collection(this, cx, CollectionFilter::NoElements))
}

/// https://dom.spec.whatwg.org/#dom-document-createdocumentfragment
#[inline(always)]
pub(crate) fn create_document_fragment(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(node_of(unsafe { dom_bindings::create_document_fragment(this.cell()) }))
}

/// https://dom.spec.whatwg.org/#dom-document-createtextnode
#[inline(always)]
pub(crate) fn create_text_node(this: &DomNode, _: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(node_of(unsafe { dom_bindings::create_text_node(this.cell(), data) }))
}

/// https://dom.spec.whatwg.org/#dom-document-createcdatasection
#[inline(always)]
pub(crate) fn create_cdata_section(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    data: Utf16String,
) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    match unsafe { dom_bindings::create_cdata_section(this.cell(), data) } {
        Ok(section) => Ok(node_of(section)),
        Err(CreateCDATASectionError::IsAnHTMLDocument) => Err(dom_exception(
            "NotSupportedError",
            "This operation is not supported for HTML documents",
        )),
        Err(CreateCDATASectionError::InvalidData) => {
            Err(dom_exception("InvalidCharacterError", "String may not contain ']]>'"))
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createcomment
#[inline(always)]
pub(crate) fn create_comment(this: &DomNode, _: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(node_of(unsafe { dom_bindings::create_comment(this.cell(), data) }))
}

/// The callback interface value of the object, with the incumbent realm as its callback context.
// NB: The bindings of a node hand the implementation the object only, so it converts the object and names the conversion
//     of the result to DOMString? itself, as the bindings do for other members.
fn x_path_ns_resolver(
    cx: &BrandedCallContext<'_>,
    resolver: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Option<XPathNSResolver>> {
    resolver
        .map(|resolver| {
            XPathNSResolver::from_js(
                cx.vm(),
                Value::from_object(resolver.object()),
                "lookupNamespaceURI",
                |vm, value| {
                    if value.is_nullish() {
                        Ok(None)
                    } else {
                        to_dom_string(vm, value).map(Some)
                    }
                },
            )
        })
        .transpose()
        .map_err(Into::into)
}

/// https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-createexpression
pub(crate) fn create_expression(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    expression: Utf16String,
    resolver: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Ref<XPathExpression>> {
    let resolver = x_path_ns_resolver(cx, resolver)?;
    let expression = x_path::compile(cx.vm(), &expression, resolver.as_ref())?;
    Ok(XPathExpression::create(cx.vm(), expression))
}

/// https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-creatensresolver
pub(crate) fn create_ns_resolver(
    _: &DomNode,
    _: &BrandedCallContext<'_>,
    node_resolver: DomNode,
) -> WebIdlResult<DomNode> {
    Ok(node_resolver)
}

/// https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-evaluate
pub(crate) fn evaluate(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    expression: Utf16String,
    context_node: DomNode,
    resolver: Option<CallbackInterfaceObject>,
    r#type: u16,
    result: Option<Ref<XPathResult>>,
) -> WebIdlResult<Ref<XPathResult>> {
    let resolver = x_path_ns_resolver(cx, resolver)?;
    let expression = x_path::compile(cx.vm(), &expression, resolver.as_ref())?;
    x_path::evaluate(cx, &expression, context_node.cell(), r#type, result)
}

/// The callback interface value of a NodeFilter, with the incumbent realm as its callback context.
// NB: The bindings of a node hand the implementation the object only, so it converts the object and names the conversion
//     of the result to unsigned short itself, as the bindings do for other members.
fn node_filter(
    cx: &BrandedCallContext<'_>,
    filter: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Option<NodeFilter>> {
    filter
        .map(|filter| {
            NodeFilter::from_js(
                cx.vm(),
                Value::from_object(filter.object()),
                "acceptNode",
                to_unsigned_short,
            )
        })
        .transpose()
        .map_err(Into::into)
}

/// https://dom.spec.whatwg.org/#dom-document-createnodeiterator
pub(crate) fn create_node_iterator(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    root: DomNode,
    what_to_show: u32,
    filter: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Ref<NodeIterator>> {
    let filter = node_filter(cx, filter)?;
    Ok(NodeIterator::create(cx, root, what_to_show, filter))
}

/// https://dom.spec.whatwg.org/#dom-document-createtreewalker
pub(crate) fn create_tree_walker(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    root: DomNode,
    what_to_show: u32,
    filter: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Ref<TreeWalker>> {
    let filter = node_filter(cx, filter)?;
    Ok(TreeWalker::create(cx, root, what_to_show, filter))
}

/// https://dom.spec.whatwg.org/#dom-document-createprocessinginstruction
#[inline(always)]
pub(crate) fn create_processing_instruction(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    target: Utf16String,
    data: Utf16String,
) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    match unsafe { dom_bindings::create_processing_instruction(this.cell(), &target, data) } {
        Ok(processing_instruction) => Ok(node_of(processing_instruction)),
        Err(CreateProcessingInstructionError::InvalidTarget) => Err(dom_exception(
            "InvalidCharacterError",
            "Invalid character in target name.",
        )),
        Err(CreateProcessingInstructionError::InvalidData) => {
            Err(dom_exception("InvalidCharacterError", "String may not contain '?>'"))
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-document-adoptnode
#[inline(always)]
pub(crate) fn adopt_node(this: &DomNode, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<DomNode> {
    // SAFETY: The nodes are live, this is a document, and the bindings run on the main thread.
    match unsafe { dom_bindings::adopt_node(this.cell(), node.cell()) } {
        Ok(()) => Ok(node),
        Err(AdoptNodeError::IsADocument) => Err(dom_exception(
            "NotSupportedError",
            "Cannot adopt a document into a document",
        )),
        Err(AdoptNodeError::IsAShadowRoot) => Err(dom_exception(
            "HierarchyRequestError",
            "Cannot adopt a shadow root into a document",
        )),
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createattribute
#[inline(always)]
pub(crate) fn create_attribute(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    local_name: Utf16String,
) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    match unsafe { dom_bindings::create_attribute(this.cell(), &local_name) } {
        Some(attr) => Ok(node_of(attr)),
        None => Err(dom_exception(
            "InvalidCharacterError",
            "Invalid character in attribute name.",
        )),
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createattributens
#[inline(always)]
pub(crate) fn create_attribute_ns(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    qualified_name: Utf16String,
) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    match unsafe { dom_bindings::create_attribute_ns(this.cell(), namespace.as_ref(), &qualified_name) } {
        Ok(attr) => Ok(node_of(attr)),
        Err(error) => Err(validate_and_extract_exception(error)),
    }
}

/// The strings of a document that web_dom_document_string() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DocumentString {
    Url = 0,
    CharacterSet = 1,
    ContentType = 2,
    Referrer = 3,
    LastModified = 4,
    CompatMode = 5,
    DesignMode = 6,
    Domain = 7,
}

/// The booleans of a document that web_dom_document_boolean() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DocumentBoolean {
    Hidden = 0,
    HasFocus = 1,
    Fullscreen = 2,
    FullscreenEnabled = 3,
    PictureInPictureEnabled = 4,
}

/// The elements of a document that web_dom_document_element() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DocumentElement {
    Head = 0,
    ScrollingElement = 1,
    RootElement = 2,
}

/// The strings of a document that web_dom_document_set_string() sets.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DocumentSetString {
    Domain = 0,
    Cookie = 1,
    DesignMode = 2,
}

/// The objects of a document that web_dom_document_object() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DocumentObject {
    Implementation = 0,
    FragmentDirective = 1,
    All = 2,
    Fonts = 3,
    Selection = 4,
    Range = 5,
}

/// The steps of a document without arguments that web_dom_document_run() runs.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DocumentSteps {
    WebkitExitFullscreen = 0,
}

unsafe extern "C" {
    fn web_dom_document_string(document: *mut c_void, which: DocumentString) -> usize;
    fn web_dom_document_cookie(exception: *mut HookException, document: *mut c_void, result: *mut usize) -> bool;
    fn web_dom_document_set_string(
        exception: *mut HookException,
        document: *mut c_void,
        which: DocumentSetString,
        value: usize,
    ) -> bool;
    fn web_dom_document_boolean(document: *mut c_void, which: DocumentBoolean) -> bool;
    fn web_dom_document_ready_state(document: *mut c_void) -> u8;
    fn web_dom_document_element(document: *mut c_void, which: DocumentElement) -> *mut NodeCell;
    fn web_dom_document_object(document: *mut c_void, which: DocumentObject) -> *mut c_void;
    fn web_dom_document_default_view(document: *mut c_void) -> *mut c_void;
    fn web_dom_document_create_element(
        exception: *mut HookException,
        document: *mut c_void,
        is_namespaced: bool,
        has_namespace: bool,
        namespace: usize,
        name: usize,
        options_is_string: bool,
        has_is: bool,
        is: usize,
        has_registry: bool,
        registry: *mut c_void,
        result: *mut *mut c_void,
    ) -> bool;
    fn web_dom_document_import_node(
        exception: *mut HookException,
        document: *mut c_void,
        node: *mut c_void,
        self_only: bool,
        registry: *mut c_void,
        result: *mut *mut c_void,
    ) -> bool;
    fn web_dom_document_open(exception: *mut HookException, document: *mut c_void) -> bool;
    fn web_dom_document_open_window(
        exception: *mut HookException,
        document: *mut c_void,
        url: usize,
        name: usize,
        features: usize,
        result: *mut *mut c_void,
    ) -> bool;
    fn web_dom_document_close(exception: *mut HookException, document: *mut c_void) -> bool;
    fn web_dom_document_write(
        exception: *mut HookException,
        document: *mut c_void,
        is_writeln: bool,
        string: usize,
    ) -> bool;
    fn web_dom_document_run(document: *mut c_void, steps: DocumentSteps);
    fn web_dom_document_exit_fullscreen(document: *mut c_void, promise: *mut c_void);
    fn web_dom_document_exit_picture_in_picture(document: *mut c_void, promise: *mut c_void);
}

/// The string of the document, which C++ keeps.
fn document_string(this: &DomNode, which: DocumentString) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, the bindings run on the main thread, and LibWeb returns an owned string.
    Ok(unsafe {
        Utf16String::from_raw_owned(web_dom_document_string(
            NonNull::from(this.cell()).cast().as_ptr(),
            which,
        ))
    })
}

/// The boolean of the document, which C++ keeps.
fn document_boolean(this: &DomNode, which: DocumentBoolean) -> WebIdlResult<bool> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    Ok(unsafe { web_dom_document_boolean(NonNull::from(this.cell()).cast().as_ptr(), which) })
}

/// The element of the document, which C++ finds.
fn document_element_of(this: &DomNode, which: DocumentElement) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live document, the bindings run on the main thread, and LibWeb returns a live element or
    //         null.
    Ok(unsafe {
        web_dom_document_element(NonNull::from(this.cell()).cast().as_ptr(), which)
            .as_ref()
            .map(|element| DomNode::from_cell(element))
    })
}

/// https://dom.spec.whatwg.org/#dom-document-url
pub(crate) fn url(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    document_string(this, DocumentString::Url)
}

/// https://dom.spec.whatwg.org/#dom-document-characterset
pub(crate) fn character_set(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    document_string(this, DocumentString::CharacterSet)
}

/// https://dom.spec.whatwg.org/#dom-document-contenttype
pub(crate) fn content_type(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    document_string(this, DocumentString::ContentType)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-referrer
pub(crate) fn referrer(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    document_string(this, DocumentString::Referrer)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-lastmodified
pub(crate) fn last_modified(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    document_string(this, DocumentString::LastModified)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-document-hidden
pub(crate) fn hidden(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    document_boolean(this, DocumentBoolean::Hidden)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-document-hasfocus
pub(crate) fn has_focus(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    document_boolean(this, DocumentBoolean::HasFocus)
}

/// https://fullscreen.spec.whatwg.org/#dom-document-fullscreen
pub(crate) fn fullscreen(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    document_boolean(this, DocumentBoolean::Fullscreen)
}

/// https://fullscreen.spec.whatwg.org/#dom-document-fullscreenenabled
pub(crate) fn fullscreen_enabled(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    document_boolean(this, DocumentBoolean::FullscreenEnabled)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-head
pub(crate) fn head(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    document_element_of(this, DocumentElement::Head)
}

/// https://drafts.csswg.org/cssom-view/#dom-document-scrollingelement
pub(crate) fn scrolling_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    document_element_of(this, DocumentElement::ScrollingElement)
}

/// https://html.spec.whatwg.org/multipage/dom.html#documentreadystate
#[derive(Clone, Copy)]
pub(crate) enum DocumentReadyState {
    Loading,
    Interactive,
    Complete,
}

/// https://html.spec.whatwg.org/multipage/interaction.html#documentvisibilitystate
pub(crate) use crate::html::visibility_state::VisibilityState as DocumentVisibilityState;

/// https://dom.spec.whatwg.org/#dictdef-elementcreationoptions
pub(crate) struct ElementCreationOptions {
    pub(crate) custom_element_registry: Option<Option<Ref<CustomElementRegistry>>>,
    pub(crate) is: Option<Utf16String>,
}

/// https://html.spec.whatwg.org/multipage/dom.html#htmlorsvgscriptelement
pub(crate) enum HTMLOrSVGScriptElement {
    HTMLScriptElement(DomNode),
    SVGScriptElement(DomNode),
}

/// (DOMString or ElementCreationOptions), the options of createElement() and createElementNS().
pub(crate) enum DOMStringOrElementCreationOptions {
    DOMString(Utf16String),
    ElementCreationOptions(ElementCreationOptions),
}

/// https://dom.spec.whatwg.org/#dictdef-importnodeoptions
pub(crate) struct ImportNodeOptions {
    pub(crate) custom_element_registry: Option<Ref<CustomElementRegistry>>,
    pub(crate) self_only: bool,
}

/// (boolean or ImportNodeOptions), the options of importNode().
pub(crate) enum BooleanOrImportNodeOptions {
    Boolean(bool),
    ImportNodeOptions(ImportNodeOptions),
}

pub(crate) use super::document_or_shadow_root::{
    active_element, adopted_style_sheets, children, custom_element_registry, element_from_point, elements_from_point,
    fullscreen_element, get_elements_by_class_name, get_elements_by_tag_name, get_elements_by_tag_name_ns, move_before,
    picture_in_picture_element, pointer_lock_element, query_selector, query_selector_all, set_adopted_style_sheets,
    style_sheets,
};

fn document_ptr(this: &DomNode) -> *mut c_void {
    this.as_ptr()
}

/// Runs steps of LibWeb on the document that store what they throw in a hook exception slot, and throws what they
/// stored in the current realm.
#[inline(always)]
fn run_document_steps(this: &DomNode, steps: impl FnOnce(*mut HookException) -> bool) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    if steps(&raw mut exception) {
        return Ok(());
    }
    // SAFETY: The node is a live document.
    let vm = unsafe { vm_of_cell(document_ptr(this)) };
    Err(hook_exception(vm, &mut exception))
}

fn registry_pointer(registry: Option<Ref<CustomElementRegistry>>) -> *mut c_void {
    registry.map_or(core::ptr::null_mut(), cell_into_abi)
}

/// The object of the document, which LibWeb keeps or makes, as its wrapper in the realm of the call.
fn document_object(this: &DomNode, cx: &BrandedCallContext<'_>, which: DocumentObject) -> Option<CppInterface> {
    // SAFETY: The node is a live document, and LibWeb returns null or a live wrappable of the interface that the IDL
    //         names.
    unsafe { wrapped_cpp_object(cx, web_dom_document_object(document_ptr(this), which)) }
}

fn set_document_string(this: &DomNode, which: DocumentSetString, value: &Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the string is lent for the call.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_set_string(exception, document_ptr(this), which, value.raw_identity())
    })?;
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-document-implementation
pub(crate) fn implementation(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    Ok(document_object(this, cx, DocumentObject::Implementation).expect("a document has a DOMImplementation"))
}

/// https://dom.spec.whatwg.org/#dom-document-compatmode
pub(crate) fn compat_mode(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16FlyString> {
    // SAFETY: The node is a live document, and LibWeb returns an owned fly string for the compat mode.
    Ok(unsafe {
        Utf16FlyString::from_raw_owned(web_dom_document_string(document_ptr(this), DocumentString::CompatMode))
    })
}

/// https://wicg.github.io/scroll-to-text-fragment/#dom-document-fragmentdirective
pub(crate) fn fragment_directive(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FragmentDirective>> {
    // SAFETY: The node is a live document, which keeps its FragmentDirective.
    let fragment_directive = unsafe { web_dom_document_object(document_ptr(this), DocumentObject::FragmentDirective) };
    // SAFETY: LibWeb returns the cell of a live FragmentDirective.
    Ok(unsafe { cell_from_abi(fragment_directive) })
}

/// https://html.spec.whatwg.org/multipage/browsers.html#dom-document-domain
pub(crate) fn domain(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    // NB: The serialization of a host is ASCII.
    Ok(UsvString::from_ascii_string(document_string(
        this,
        DocumentString::Domain,
    )?))
}

/// https://html.spec.whatwg.org/multipage/browsers.html#dom-document-domain
pub(crate) fn set_domain(this: &DomNode, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    set_document_string(this, DocumentSetString::Domain, value.as_utf16_string())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-cookie
pub(crate) fn cookie(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    let mut cookie = 0;
    // SAFETY: The node is a live document.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_cookie(exception, document_ptr(this), &raw mut cookie)
    })?;
    // SAFETY: LibWeb wrote an owned string where the call completed normally.
    // NB: The cookie string is converted to a JS value as is, as the C++ bindings did.
    Ok(unsafe { Utf16String::from_raw_owned(cookie) })
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-cookie
pub(crate) fn set_cookie(this: &DomNode, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    set_document_string(this, DocumentSetString::Cookie, value.as_utf16_string())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-readystate
pub(crate) fn ready_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DocumentReadyState> {
    // SAFETY: The node is a live document.
    Ok(match unsafe { web_dom_document_ready_state(document_ptr(this)) } {
        0 => DocumentReadyState::Loading,
        1 => DocumentReadyState::Interactive,
        2 => DocumentReadyState::Complete,
        _ => unreachable!("LibWeb returns a DocumentReadyState"),
    })
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-document-defaultview
pub(crate) fn default_view(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
    // NB: The conversion to a JS value finds the object that scripts of the realm of the call see for the WindowProxy.
    // SAFETY: The node is a live document.
    let window_proxy = unsafe { web_dom_document_default_view(document_ptr(this)) };
    // SAFETY: LibWeb returns null or a live WindowProxy.
    Ok(unsafe { window_proxy_object(window_proxy) })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#designMode
pub(crate) fn design_mode(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    document_string(this, DocumentString::DesignMode)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#designMode
pub(crate) fn set_design_mode(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_document_string(this, DocumentSetString::DesignMode, &value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-document-visibilitystate
pub(crate) fn visibility_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DocumentVisibilityState> {
    // SAFETY: The node is a live document.
    Ok(
        match unsafe { web_bindings_document_visibility_state(document_ptr(this)) } {
            0 => DocumentVisibilityState::Visible,
            1 => DocumentVisibilityState::Hidden,
            _ => unreachable!("LibWeb returns a VisibilityState"),
        },
    )
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-all
pub(crate) fn all(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    Ok(document_object(this, cx, DocumentObject::All).expect("a document keeps its HTMLAllCollection"))
}

/// https://w3c.github.io/picture-in-picture/#dom-document-pictureinpictureenabled
pub(crate) fn picture_in_picture_enabled(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    document_boolean(this, DocumentBoolean::PictureInPictureEnabled)
}

/// https://svgwg.org/svg2-draft/struct.html#__svg__SVGDocument__rootElement
pub(crate) fn root_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    document_element_of(this, DocumentElement::RootElement)
}

/// https://drafts.csswg.org/css-font-loading/#dom-documentorshadowroot-fonts
pub(crate) fn fonts(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FontFaceSet>> {
    // SAFETY: The node is a live document, which keeps its FontFaceSet.
    let fonts = unsafe { web_dom_document_object(document_ptr(this), DocumentObject::Fonts) };
    // SAFETY: LibWeb returns the cell of a live FontFaceSet.
    Ok(unsafe { cell_from_abi(fonts) })
}

fn create_an_element(
    this: &DomNode,
    namespace: Option<Option<&Utf16String>>,
    name: &Utf16String,
    options: &DOMStringOrElementCreationOptions,
) -> WebIdlResult<DomNode> {
    let (options_is_string, is, registry) = match options {
        DOMStringOrElementCreationOptions::DOMString(is) => (true, Some(is), None),
        DOMStringOrElementCreationOptions::ElementCreationOptions(options) => {
            (false, options.is.as_ref(), options.custom_element_registry)
        }
    };
    let mut element = core::ptr::null_mut();
    // SAFETY: The node is a live document, the strings and the registry are lent for the call.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_create_element(
            exception,
            document_ptr(this),
            namespace.is_some(),
            namespace.flatten().is_some(),
            namespace.flatten().map_or(0, Utf16String::raw_identity),
            name.raw_identity(),
            options_is_string,
            is.is_some(),
            is.map_or(0, Utf16String::raw_identity),
            registry.is_some(),
            registry_pointer(registry.flatten()),
            &raw mut element,
        )
    })?;
    // SAFETY: LibWeb wrote a live element where the call completed normally.
    Ok(unsafe { DomNode::from_ptr(element) }.expect("LibWeb creates an element"))
}

/// https://dom.spec.whatwg.org/#dom-document-createelement
pub(crate) fn create_element(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    local_name: Utf16String,
    options: DOMStringOrElementCreationOptions,
) -> WebIdlResult<DomNode> {
    create_an_element(this, None, &local_name, &options)
}

/// https://dom.spec.whatwg.org/#dom-document-createelementns
pub(crate) fn create_element_ns(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    qualified_name: Utf16String,
    options: DOMStringOrElementCreationOptions,
) -> WebIdlResult<DomNode> {
    create_an_element(this, Some(namespace.as_ref()), &qualified_name, &options)
}

/// https://dom.spec.whatwg.org/#dom-document-importnode
pub(crate) fn import_node(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    node: DomNode,
    options: BooleanOrImportNodeOptions,
) -> WebIdlResult<DomNode> {
    let (self_only, registry) = match options {
        BooleanOrImportNodeOptions::Boolean(subtree) => (!subtree, None),
        BooleanOrImportNodeOptions::ImportNodeOptions(options) => (options.self_only, options.custom_element_registry),
    };
    let mut imported_node = core::ptr::null_mut();
    // SAFETY: The nodes are live, this is a document, and the registry is lent for the call.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_import_node(
            exception,
            document_ptr(this),
            node.as_ptr(),
            self_only,
            registry_pointer(registry),
            &raw mut imported_node,
        )
    })?;
    // SAFETY: LibWeb wrote a live node where the call completed normally.
    Ok(unsafe { DomNode::from_ptr(imported_node) }.expect("LibWeb imports the node"))
}

/// https://dom.spec.whatwg.org/#dom-document-createevent
pub(crate) fn create_event(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    interface: Utf16String,
) -> WebIdlResult<CppInterface> {
    let vm = cx.vm();
    // SAFETY: The node is a live document.
    let time_stamp = unsafe { current_high_resolution_time_of_node_document(document_ptr(this)) };

    // NB: A RustUIEvent whose type is the empty string, for an object of an interface that inherits from UIEvent to own.
    let ui_event = |kind| {
        // SAFETY: The view is null.
        unsafe {
            CppEvent::create_ui_event_for_owner_at(
                time_stamp,
                &Utf16String::default(),
                false,
                false,
                false,
                core::ptr::null_mut(),
                0,
                kind,
            )
        }
    };
    let owned_by = |initialize: fn(&Vm, CppEvent), kind| {
        let event = ui_event(kind);
        let cell = event.as_ptr();
        initialize(vm, event);
        cell
    };

    // NB: This is named event here, since we do step 5 and 6 as soon as possible for each case.
    // 1. Let constructor be null.
    let mut event = core::ptr::null_mut();

    // 2. If interface is an ASCII case-insensitive match for any of the strings in the first column in the following
    //    table, then set constructor to the interface in the second column on the same row as the matching string:
    if let Utf16StringUnits::Ascii(interface) = interface.as_units() {
        let is = |name: &str| interface.eq_ignore_ascii_case(name.as_bytes());
        if is("beforeunloadevent") {
            event = create_before_unload_event_for_create_event(vm, time_stamp);
        } else if is("compositionevent") {
            event = owned_by(initialize_composition_event_for_create_event, UIEventKind::UIEvent);
        } else if is("customevent") {
            event = create_custom_event_for_create_event(vm, time_stamp);
        } else if is("devicemotionevent") {
            // FIXME: Create DeviceMotionEvent
            event = create_event_for_create_event(time_stamp);
        } else if is("deviceorientationevent") {
            // FIXME: Create DeviceOrientationEvent
            event = create_event_for_create_event(time_stamp);
        } else if is("dragevent") {
            event = owned_by(initialize_drag_event_for_create_event, UIEventKind::MouseEvent);
        } else if is("event") || is("events") {
            event = create_event_for_create_event(time_stamp);
        } else if is("focusevent") {
            event = owned_by(initialize_focus_event, UIEventKind::UIEvent);
        } else if is("hashchangeevent") {
            event = create_hash_change_event_for_create_event(vm, time_stamp);
        } else if is("htmlevents") {
            event = create_event_for_create_event(time_stamp);
        } else if is("keyboardevent") {
            event = owned_by(initialize_keyboard_event_for_create_event, UIEventKind::UIEvent);
        } else if is("messageevent") {
            event = MessageEvent::create_for_create_event(vm, time_stamp).event().as_ptr();
        } else if is("mouseevent") || is("mouseevents") {
            event = owned_by(initialize_mouse_event_for_create_event, UIEventKind::MouseEvent);
        } else if is("storageevent") {
            event = create_storage_event_for_create_event(vm, time_stamp);
        } else if is("svgevents") {
            event = create_event_for_create_event(time_stamp);
        } else if is("textevent") {
            event = owned_by(initialize_text_event_for_create_event, UIEventKind::UIEvent);
        } else if is("touchevent") {
            // INTEROP: Blink gates this legacy factory on touch feature detection even though its constructor is
            //          exposed.
            if maximum_touch_points() > 0 {
                event = owned_by(initialize_touch_event_for_create_event, UIEventKind::UIEvent);
            }
        } else if is("uievent") || is("uievents") {
            event = create_ui_event_for_create_event(time_stamp);
        }
    }

    // 3. If constructor is null, then throw a "NotSupportedError" DOMException.
    if event.is_null() {
        return Err(dom_exception("NotSupportedError", "No constructor for interface found"));
    }

    // FIXME: 4. If the interface indicated by constructor is not exposed on the relevant global object of this, then
    //           throw a "NotSupportedError" DOMException.

    // NOTE: These are done in the if-chain above
    // 5. Let event be the result of creating an event given constructor.
    // 6. Initialize event’s type attribute to the empty string.
    // 7. Initialize event’s timeStamp attribute to the result of calling current high resolution time with this’s
    //    relevant global object.
    // NOTE: This is handled by each constructor.

    // SAFETY: The event is a new live event.
    let event = unsafe { CppEvent::from_raw(event) };

    // 8. Initialize event’s isTrusted attribute to false.
    event.set_is_trusted(false);

    // 9. Unset event’s initialized flag.
    event.set_initialized(false);

    // 10. Return event.
    // SAFETY: The event is live.
    Ok(unsafe { wrapped_cpp_object(cx, event.as_ptr()) }.expect("the event is not null"))
}

/// https://dom.spec.whatwg.org/#dom-document-createrange
pub(crate) fn create_range(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DomRange> {
    // SAFETY: The node is a live document, and LibWeb returns a live range.
    let range = unsafe { web_dom_document_object(document_ptr(this), DocumentObject::Range) };
    // SAFETY: LibWeb returns the cell of a new live Range.
    Ok(unsafe { DomRange::from_cell(&*range.cast::<RangeCell>()) })
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-getelementsbyname
pub(crate) fn get_elements_by_name(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    element_name: Utf16String,
) -> WebIdlResult<CppInterface> {
    node_collection(this, cx, NodeCollection::Name, Some(&element_name), None)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-open
pub(crate) fn open(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    _: Option<Utf16String>,
    _: Option<Utf16String>,
) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live document.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_open(exception, document_ptr(this))
    })?;
    Ok(*this)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-open-window
pub(crate) fn open_window(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    url: UsvString,
    name: Utf16String,
    features: Utf16String,
) -> WebIdlResult<Option<CppInterface>> {
    let mut window_proxy = core::ptr::null_mut();
    // SAFETY: The node is a live document, and the strings are lent for the call.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_open_window(
            exception,
            document_ptr(this),
            url.as_utf16_string().raw_identity(),
            name.raw_identity(),
            features.raw_identity(),
            &raw mut window_proxy,
        )
    })?;
    // SAFETY: LibWeb wrote null or a live WindowProxy where the call completed normally.
    Ok(unsafe { window_proxy_in_realm(cx, window_proxy) })
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-close
pub(crate) fn close(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live document.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_close(exception, document_ptr(this))
    })?;
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#document-write-steps
fn run_the_document_write_steps(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    text: &MarkedVec<'_, TrustedHTMLOrDOMString>,
    is_writeln: bool,
    sink: &str,
) -> WebIdlResult<()> {
    let values = || (0..text.len()).map(|index| text.get(index).expect("the index is in range"));

    // 1. Let string be the empty string.
    let mut string = Vec::new();

    // 2. Let isTrusted be false if text contains a string; otherwise true.
    let is_trusted = values().all(|value| matches!(value, TrustedHTMLOrDOMString::TrustedHTML(_)));

    // 3. For each value of text:
    for value in values() {
        match value {
            // 1. If value is a TrustedHTML object, then append value's associated data to string.
            TrustedHTMLOrDOMString::TrustedHTML(value) => string.extend_from_slice(&value.data().to_utf16()),
            // 2. Otherwise, append value to string.
            TrustedHTMLOrDOMString::DOMString(value) => string.extend_from_slice(&value.to_utf16()),
        }
    }
    let mut string = Utf16String::from_utf16(&string);

    // 4. If isTrusted is false, set string to the result of invoking the Get Trusted Type compliant string algorithm
    //    with TrustedHTML, this's relevant global object, string, sink, and "script".
    if !is_trusted {
        string = get_trusted_type_compliant_string_for_script(
            this,
            cx,
            TrustedTypeName::TrustedHTML,
            TrustedTypeOrString::String(string),
            sink,
        )?;
    }

    // NB: C++ runs the remaining steps, see Document::run_the_document_write_steps().
    // SAFETY: The node is a live document.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_write(exception, document_ptr(this), is_writeln, string.raw_identity())
    })?;
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-write
pub(crate) fn write(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    text: MarkedVec<'_, TrustedHTMLOrDOMString>,
) -> WebIdlResult<()> {
    // The document.write(...text) method steps are to run the document write steps with this, text, false, and
    // "Document write".
    run_the_document_write_steps(this, cx, &text, false, "Document write")
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-writeln
pub(crate) fn writeln(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    text: MarkedVec<'_, TrustedHTMLOrDOMString>,
) -> WebIdlResult<()> {
    // The document.writeln(...text) method steps are to run the document write steps with this, text, true, and
    // "Document writeln".
    run_the_document_write_steps(this, cx, &text, true, "Document writeln")
}

/// https://w3c.github.io/editing/docs/execCommand/#execcommand()
pub(crate) fn exec_command(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    command_id: Utf16String,
    _show_ui: bool,
    value: TrustedHTMLOrDOMString,
) -> WebIdlResult<bool> {
    let compliant_value = |is_insert_html: bool| {
        let value = TrustedTypeOrString::from(value);
        if !is_insert_html {
            return Ok(value.stringified());
        }
        get_trusted_type_compliant_string_for_script(
            this,
            cx,
            TrustedTypeName::TrustedHTML,
            value,
            "Document execCommand",
        )
    };
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    match unsafe { exec_command::exec_command(this.cell(), &command_id, compliant_value) } {
        Ok(result) => Ok(result),
        Err(ExecCommandError::NotAnHtmlDocument) => Err(not_an_html_document("execCommand")),
        Err(ExecCommandError::Value(exception)) => Err(exception),
    }
}

/// The "InvalidStateError" DOMException that the method `method` throws on a document that is not an HTML document.
fn not_an_html_document(method: &str) -> Exception {
    dom_exception(
        "InvalidStateError",
        &format!("{method} is only supported on HTML documents"),
    )
}

fn query_command(this: &DomNode, which: QueryCommand, command_id: &Utf16String, method: &str) -> WebIdlResult<bool> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { exec_command::query_command(this.cell(), which, command_id) }.map_err(|_| not_an_html_document(method))
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandenabled()
pub(crate) fn query_command_enabled(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<bool> {
    query_command(this, QueryCommand::Enabled, &command_id, "queryCommandEnabled")
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandindeterm()
pub(crate) fn query_command_indeterm(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<bool> {
    query_command(this, QueryCommand::Indeterm, &command_id, "queryCommandIndeterm")
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandstate()
pub(crate) fn query_command_state(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<bool> {
    query_command(this, QueryCommand::State, &command_id, "queryCommandState")
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandsupported()
pub(crate) fn query_command_supported(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<bool> {
    query_command(this, QueryCommand::Supported, &command_id, "queryCommandSupported")
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandvalue()
pub(crate) fn query_command_value(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { exec_command::query_command_value(this.cell(), &command_id) }
        .map_err(|_| not_an_html_document("queryCommandValue"))
}

/// https://w3c.github.io/pointerlock/#dom-document-exitpointerlock
pub(crate) fn exit_pointer_lock(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    crate::pointer_lock::exit_pointer_lock_of_document(cx.vm(), *this);
    Ok(())
}

/// https://fullscreen.spec.whatwg.org/#dom-document-exitfullscreen
pub(crate) fn exit_fullscreen(this: &DomNode, _: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
    let promise = promise.raw();
    // SAFETY: The node is a live document, and the promise is live.
    unsafe { web_dom_document_exit_fullscreen(document_ptr(this), promise.as_ptr().cast()) };
    Ok(())
}

/// https://fullscreen.spec.whatwg.org/#dom-document-webkitexitfullscreen
pub(crate) fn webkit_exit_fullscreen(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live document.
    unsafe { web_dom_document_run(document_ptr(this), DocumentSteps::WebkitExitFullscreen) };
    Ok(())
}

/// https://w3c.github.io/picture-in-picture/#dom-document-exitpictureinpicture
pub(crate) fn exit_picture_in_picture(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    // SAFETY: The node is a live document, and the promise is live.
    unsafe { web_dom_document_exit_picture_in_picture(document_ptr(this), promise.as_ptr().cast()) };
    Ok(())
}

/// https://w3c.github.io/selection-api/#dom-document-getselection
pub(crate) fn get_selection(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<Selection>>> {
    // SAFETY: The node is a live document.
    let selection = unsafe { web_dom_document_object(document_ptr(this), DocumentObject::Selection) };
    if selection.is_null() {
        return Ok(None);
    }
    // SAFETY: LibWeb returns the cell of a live Selection.
    Ok(Some(unsafe { cell_from_abi(selection) }))
}

/// https://dom.spec.whatwg.org/#dom-document-document
pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // The new Document() constructor steps are to set this’s origin to the origin of current global object’s
    // associated Document.
    // NB: C++ creates the document, with the Window of the current realm as its relevant global object.
    let window = window_from_global_object(cx.realm().global_object())
        .expect("Document is exposed only to Window, so the current global object is a Window");
    // SAFETY: The Window is live.
    let document = unsafe { web_dom_document_create_for_constructor(window.as_ptr()) };
    // SAFETY: LibWeb returns a live Document.
    Ok(unsafe { DomNode::from_ptr(document) }.expect("LibWeb creates the document"))
}

/// (ParseHTMLUnsafeOptions or TrustedHTMLParserOptions), which the IDL of Document.parseHTMLUnsafe() names without a
/// typedef.
pub(crate) enum ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions {
    ParseHTMLUnsafeOptions(ParseHTMLUnsafeOptions),
    TrustedHTMLParserOptions(Ref<TrustedHTMLParserOptions>),
}

/// A new Document for parseHTML() and parseHTMLUnsafe(), whose content type is "text/html" and whose allow
/// declarative shadow roots is true.
fn create_document_for_parse_html(settings_object: &CppEnvironmentSettingsObject) -> DomNode {
    // SAFETY: The settings object is live, and the bindings run on the main thread.
    let document = unsafe { web_dom_document_create_for_parse_html(settings_object.as_ptr()) };
    // SAFETY: LibWeb returns a new live Document.
    node_of(unsafe { document.as_ref() })
}

fn set_origin_for_parse_html(document: &DomNode, settings_object: &CppEnvironmentSettingsObject) {
    // SAFETY: The document and the settings object are live, and the bindings run on the main thread.
    unsafe { web_dom_document_set_origin_for_parse_html(document.cell(), settings_object.as_ptr()) }
}

// https://html.spec.whatwg.org/multipage/parsing.html#parse-html-from-a-string
fn parse_html_from_a_string(document: &DomNode, html: &Utf16String, sanitizer_config: Option<SanitizerConfiguration>) {
    let configuration = sanitizer_config.map_or(core::ptr::null(), |configuration| {
        Arc::into_raw(Arc::new(configuration)).cast()
    });
    // SAFETY: The document is live, C++ takes the reference to the configuration, and the bindings run on the main
    //         thread.
    unsafe { web_dom_document_parse_html_from_a_string(document.cell(), html.raw_identity(), configuration) }
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-parsehtmlunsafe
pub(crate) fn parse_html_unsafe(
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<DomNode> {
    // NB: The realm of the call is the current realm, and the global object of its settings object is the current
    //     global object, in the principal realm.
    let settings_object = relevant_settings_object(cx.realm().global_object());
    let global = settings_object.global_object();

    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with the current global object, html, options, and "Document parseHTMLUnsafe".
    // NB: A ParseHTMLUnsafeOptions has no runScripts member, which these algorithms read with default false.
    let options = match options {
        ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions::ParseHTMLUnsafeOptions(options) => {
            SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::SetHTMLUnsafeOptions(SetHTMLUnsafeOptions {
                sanitizer: options.sanitizer,
                run_scripts: false,
            })
        }
        ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions::TrustedHTMLParserOptions(trusted_options) => {
            SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::TrustedHTMLParserOptions(trusted_options)
        }
    };
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        global,
        html,
        options,
        "Document parseHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Let document be a new Document, whose content type is "text/html" and origin is this's relevant global
    //    object's associated Document's origin.
    // NOTE: Since document does not have a browsing context, scripting is disabled.
    // 3. Set document's allow declarative shadow roots to true.
    // NB: This sets the origin after parsing, as LibWeb always has.
    let document = create_document_for_parse_html(&settings_object);

    // 4. Let sanitizerConfig be the result of getting a sanitizer config from options given compliantOptions and
    //    false.
    let sanitizer_options = match compliant_options {
        SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::SetHTMLUnsafeOptions(options) => {
            SanitizerOptions::Dictionary(options.sanitizer)
        }
        SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::TrustedHTMLParserOptions(trusted_options) => {
            SanitizerOptions::Trusted(trusted_options)
        }
    };
    let sanitizer_config = get_a_sanitizer_config_from_options(&sanitizer_options, false)?;

    // 5. Parse HTML from a string given document, compliantHTML, and sanitizerConfig.
    parse_html_from_a_string(&document, &compliant_html, sanitizer_config);

    set_origin_for_parse_html(&document, &settings_object);

    // 6. Return document.
    Ok(document)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-parsehtml
pub(crate) fn parse_html(
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<DomNode> {
    // NB: The global object of the realm of the call is this's relevant global object.
    let settings_object = relevant_settings_object(cx.realm().global_object());

    // 1. Let document be a new Document, whose content type is "text/html" and origin is this's relevant global
    //    object's associated Document's origin.
    // NOTE: Since document does not have a browsing context, scripting is disabled.
    // 2. Set document's allow declarative shadow roots to true.
    let document = create_document_for_parse_html(&settings_object);
    set_origin_for_parse_html(&document, &settings_object);

    // 3. Let sanitizerConfig be the result of getting a sanitizer config from options given options and true.
    let sanitizer_config =
        get_a_sanitizer_config_from_options(&SanitizerOptions::Dictionary(Some(options.sanitizer)), true)?;

    // 4. Assert: sanitizerConfig is non-null.
    // NOTE: The sanitizer member of SetHTMLOptions defaults to "default".
    assert!(
        sanitizer_config.is_some(),
        "a SetHTMLOptions always has a sanitizer config"
    );

    // 5. Parse HTML from a string given document, html, and sanitizerConfig.
    parse_html_from_a_string(&document, &html, sanitizer_config);

    // 6. Return document.
    Ok(document)
}
