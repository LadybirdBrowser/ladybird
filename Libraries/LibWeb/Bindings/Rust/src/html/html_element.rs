/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLElement that are implemented in Rust, https://html.spec.whatwg.org/multipage/dom.html#htmlelement

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libweb_rust::dom::bindings::{
    self as dom_bindings, HTMLElementBooleanMember, HTMLElementStringMember, Hidden, HiddenValue, HookException,
    InvalidContentEditableValue, OuterTextException, PopoverException,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, check_validity, dom_exception, hook_exception, wrapped_cpp_object};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::element::long_layout_metric;
pub(crate) use crate::html::html_or_svg_or_math_ml_element::{
    attribute_style_map, blur, dataset, focus, nonce, set_nonce, set_tab_index, style, tab_index,
};
use libweb_rust::dom::cssom_view::LayoutMetric;

/// https://html.spec.whatwg.org/multipage/interaction.html#focusoptions
pub(crate) struct FocusOptions {
    pub(crate) focus_visible: Option<bool>,
    pub(crate) prevent_scroll: bool,
}

/// https://html.spec.whatwg.org/multipage/dom.html#showpopoveroptions
pub(crate) struct ShowPopoverOptions {
    pub(crate) source: Option<CppInterface>,
}

/// https://html.spec.whatwg.org/multipage/dom.html#togglepopoveroptions
pub(crate) struct TogglePopoverOptions {
    pub(crate) parent: ShowPopoverOptions,
    pub(crate) force: Option<bool>,
}

pub(crate) enum BooleanOrUnrestrictedDoubleOrDOMString {
    Boolean(bool),
    UnrestrictedDouble(f64),
    DOMString(Utf16String),
}

pub(crate) enum TogglePopoverOptionsOrBoolean {
    TogglePopoverOptions(TogglePopoverOptions),
    Boolean(bool),
}

fn popover_exception(exception: PopoverException) -> Exception {
    match exception {
        PopoverException::NotSupported => dom_exception("NotSupportedError", "Element is not a popover"),
        PopoverException::InvalidState => {
            dom_exception("InvalidStateError", "Element is not in a valid state to show a popover")
        }
    }
}

/// The node of the source member of popover options, an HTML element.
fn source_node(source: Option<&CppInterface>) -> Option<DomNode> {
    source.map(|source| {
        DomNode::of_wrapper(&source.wrapper(), NodeClassId::HTMLElement).expect("the source is an HTML element")
    })
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-popover
pub(crate) fn popover(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::html_element_popover(this.cell()) }.map(Utf16String::from_utf8))
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-popover
pub(crate) fn set_popover(this: &DomNode, _: &BrandedCallContext<'_>, value: Option<Utf16String>) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_html_element_popover(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-showpopover
pub(crate) fn show_popover(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    options: ShowPopoverOptions,
) -> WebIdlResult<()> {
    let source = source_node(options.source.as_ref());
    // SAFETY: The nodes are live HTML elements, and the bindings run on the main thread.
    unsafe { dom_bindings::html_element_show_popover(this.cell(), source.as_ref().map(DomNode::cell)) }
        .map_err(popover_exception)
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-hidepopover
pub(crate) fn hide_popover(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::html_element_hide_popover(this.cell()) }.map_err(popover_exception)
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-togglepopover
pub(crate) fn toggle_popover(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    options: TogglePopoverOptionsOrBoolean,
) -> WebIdlResult<bool> {
    // 1. Let force be null.
    // 2. If options is a boolean, set force to options.
    // 3. Otherwise, if options["force"] exists, set force to options["force"].
    // 4. Let source be options["source"] if it exists; otherwise, null.
    let (force, source) = match &options {
        TogglePopoverOptionsOrBoolean::Boolean(force) => (Some(*force), None),
        TogglePopoverOptionsOrBoolean::TogglePopoverOptions(options) => {
            (options.force, source_node(options.parent.source.as_ref()))
        }
    };
    // SAFETY: The nodes are live HTML elements, and the bindings run on the main thread.
    unsafe { dom_bindings::html_element_toggle_popover(this.cell(), force, source.as_ref().map(DomNode::cell)) }
        .map_err(popover_exception)
}

fn boolean_member(this: &DomNode, member: HTMLElementBooleanMember) -> WebIdlResult<bool> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::html_element_boolean_member(this.cell(), member) })
}

fn set_boolean_member(this: &DomNode, member: HTMLElementBooleanMember, value: bool) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_html_element_boolean_member(this.cell(), member, value) };
    Ok(())
}

fn string_member(this: &DomNode, member: HTMLElementStringMember) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(Utf16String::from_utf8(unsafe {
        dom_bindings::html_element_string_member(this.cell(), member)
    }))
}

fn set_string_member(this: &DomNode, member: HTMLElementStringMember, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_html_element_string_member(this.cell(), member, value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-translate
pub(crate) fn translate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    boolean_member(this, HTMLElementBooleanMember::Translate)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-translate
pub(crate) fn set_translate(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    set_boolean_member(this, HTMLElementBooleanMember::Translate, value)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-dir
pub(crate) fn dir(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    string_member(this, HTMLElementStringMember::Dir)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-dir
pub(crate) fn set_dir(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_string_member(this, HTMLElementStringMember::Dir, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
pub(crate) fn hidden(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<BooleanOrUnrestrictedDoubleOrDOMString>> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(Some(match unsafe { dom_bindings::html_element_hidden(this.cell()) } {
        Hidden::UntilFound => BooleanOrUnrestrictedDoubleOrDOMString::DOMString(Utf16String::from_utf8("until-found")),
        Hidden::Boolean(hidden) => BooleanOrUnrestrictedDoubleOrDOMString::Boolean(hidden),
    }))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
pub(crate) fn set_hidden(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    value: Option<BooleanOrUnrestrictedDoubleOrDOMString>,
) -> WebIdlResult<()> {
    let value = match value {
        Some(BooleanOrUnrestrictedDoubleOrDOMString::Boolean(value)) => HiddenValue::Boolean(value),
        Some(BooleanOrUnrestrictedDoubleOrDOMString::UnrestrictedDouble(value)) => HiddenValue::Double(value),
        Some(BooleanOrUnrestrictedDoubleOrDOMString::DOMString(value)) => HiddenValue::String(value),
        None => HiddenValue::Null,
    };
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_html_element_hidden(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
pub(crate) fn draggable(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    boolean_member(this, HTMLElementBooleanMember::Draggable)
}

/// https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
pub(crate) fn set_draggable(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    set_boolean_member(this, HTMLElementBooleanMember::Draggable, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
pub(crate) fn spellcheck(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    boolean_member(this, HTMLElementBooleanMember::Spellcheck)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
pub(crate) fn set_spellcheck(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    set_boolean_member(this, HTMLElementBooleanMember::Spellcheck, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
pub(crate) fn writing_suggestions(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    string_member(this, HTMLElementStringMember::WritingSuggestions)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
pub(crate) fn set_writing_suggestions(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_string_member(this, HTMLElementStringMember::WritingSuggestions, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#attr-autocapitalize
pub(crate) fn autocapitalize(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    string_member(this, HTMLElementStringMember::Autocapitalize)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#attr-autocapitalize
pub(crate) fn set_autocapitalize(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_string_member(this, HTMLElementStringMember::Autocapitalize, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
pub(crate) fn autocorrect(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    boolean_member(this, HTMLElementBooleanMember::Autocorrect)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
pub(crate) fn set_autocorrect(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    set_boolean_member(this, HTMLElementBooleanMember::Autocorrect, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-contenteditable
pub(crate) fn content_editable(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(Utf16String::from_ascii(
        unsafe { dom_bindings::html_element_content_editable(this.cell()) }.as_bytes(),
    ))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-contenteditable
pub(crate) fn set_content_editable(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_html_element_content_editable(this.cell(), value) }.map_err(
        |InvalidContentEditableValue| {
            dom_exception(
                "SyntaxError",
                "Invalid contentEditable value, must be 'true', 'false', 'plaintext-only' or 'inherit'",
            )
        },
    )
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-iscontenteditable
pub(crate) fn is_content_editable(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::html_element_is_content_editable(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-accesskeylabel
pub(crate) fn access_key_label(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::html_element_access_key_label(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-click
pub(crate) fn click(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::html_element_click(this.cell()) };
    Ok(())
}

unsafe extern "C" {
    fn web_html_element_scroll_parent(element: *mut c_void) -> *mut NodeCell;
    fn web_html_element_get_the_text(element: *mut c_void) -> usize;
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-scrollparent
pub(crate) fn scroll_parent(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live HTML element, the bindings run on the main thread, and LibWeb returns a live element
    //         or null.
    Ok(unsafe {
        web_html_element_scroll_parent(NonNull::from(this.cell()).cast().as_ptr())
            .as_ref()
            .map(|element| DomNode::from_cell(element))
    })
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetparent
pub(crate) fn offset_parent(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live HTML element, the bindings run on the main thread, and the offset parent is a live
    //         element.
    Ok(unsafe {
        libweb_rust::dom::cssom_view::html_element_offset_parent(this.cell()).map(|element| DomNode::from_cell(element))
    })
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsettop
pub(crate) fn offset_top(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, LayoutMetric::OffsetTop)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetleft
pub(crate) fn offset_left(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, LayoutMetric::OffsetLeft)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetwidth
pub(crate) fn offset_width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, LayoutMetric::OffsetWidth)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetheight
pub(crate) fn offset_height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, LayoutMetric::OffsetHeight)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-innertext
pub(crate) fn inner_text(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The innerText and outerText getter steps are to return the result of running get the text steps with this.
    get_the_text(this)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-outertext
pub(crate) fn outer_text(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The innerText and outerText getter steps are to return the result of running get the text steps with this.
    get_the_text(this)
}

/// https://html.spec.whatwg.org/multipage/dom.html#get-the-text-steps
pub(crate) fn get_the_text(this: &DomNode) -> WebIdlResult<Utf16String> {
    // NB: The steps query the layout, which C++ runs.
    // SAFETY: The node is a live HTML element, the bindings run on the main thread, and LibWeb returns an owned string.
    Ok(unsafe {
        Utf16String::from_raw_owned(web_html_element_get_the_text(
            NonNull::from(this.cell()).cast().as_ptr(),
        ))
    })
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-innertext
pub(crate) fn set_inner_text(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // The innerText setter steps are to run set the inner text steps with this and the given value.
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::html_element_set_inner_text(this.cell(), &value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute:dom-outertext-2
pub(crate) fn set_outer_text(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    match unsafe { dom_bindings::html_element_set_outer_text(this.cell(), &value) } {
        Ok(()) => Ok(()),
        Err(OuterTextException::ParentIsNull) => Err(dom_exception(
            "NoModificationAllowedError",
            "setOuterText: parent is null",
        )),
        Err(OuterTextException::Replace(validity)) => check_validity(validity),
    }
}

unsafe extern "C" {
    fn web_html_element_attach_internals(
        exception: *mut HookException,
        element: *mut c_void,
        result: *mut *mut c_void,
    ) -> bool;
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-attachinternals
pub(crate) fn attach_internals(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    let mut exception = HookException::new();
    let mut internals = core::ptr::null_mut();
    // SAFETY: The slot holds no exception, and the node is a live HTML element.
    if !unsafe { web_html_element_attach_internals(&raw mut exception, this.as_ptr(), &raw mut internals) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    // SAFETY: LibWeb wrote a live ElementInternals where the call completed normally.
    Ok(unsafe { wrapped_cpp_object(cx, internals) }.expect("attachInternals() returns an ElementInternals"))
}
