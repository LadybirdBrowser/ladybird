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
    self as dom_bindings, CustomElementState, HTMLElementBooleanMember, HTMLElementStringMember, Hidden, HiddenValue,
    InvalidContentEditableValue, OuterTextException, PopoverException,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, check_validity, dom_exception};
use crate::bindings::interface::{Ref, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::element::long_layout_metric;
use crate::html::custom_element_registry::definition_from_abi;
use crate::html::element_internals::ElementInternals;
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
pub(crate) fn popover(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    Ok(dom_bindings::html_element_popover(cx, this.cell()).map(Utf16String::from_utf8))
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-popover
pub(crate) fn set_popover(this: &DomNode, cx: &BrandedCallContext<'_>, value: Option<Utf16String>) -> WebIdlResult<()> {
    dom_bindings::set_html_element_popover(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-showpopover
pub(crate) fn show_popover(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    options: ShowPopoverOptions,
) -> WebIdlResult<()> {
    let source = source_node(options.source.as_ref());
    dom_bindings::html_element_show_popover(cx, this.cell(), source.as_ref().map(DomNode::cell))
        .map_err(popover_exception)
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-hidepopover
pub(crate) fn hide_popover(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::html_element_hide_popover(cx, this.cell()).map_err(popover_exception)
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-togglepopover
pub(crate) fn toggle_popover(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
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
    dom_bindings::html_element_toggle_popover(cx, this.cell(), force, source.as_ref().map(DomNode::cell))
        .map_err(popover_exception)
}

fn boolean_member(this: &DomNode, cx: &BrandedCallContext<'_>, member: HTMLElementBooleanMember) -> WebIdlResult<bool> {
    Ok(dom_bindings::html_element_boolean_member(cx, this.cell(), member))
}

fn set_boolean_member(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    member: HTMLElementBooleanMember,
    value: bool,
) -> WebIdlResult<()> {
    dom_bindings::set_html_element_boolean_member(cx, this.cell(), member, value);
    Ok(())
}

fn string_member(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    member: HTMLElementStringMember,
) -> WebIdlResult<Utf16String> {
    Ok(Utf16String::from_utf8(dom_bindings::html_element_string_member(
        cx,
        this.cell(),
        member,
    )))
}

fn set_string_member(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    member: HTMLElementStringMember,
    value: Utf16String,
) -> WebIdlResult<()> {
    dom_bindings::set_html_element_string_member(cx, this.cell(), member, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-translate
pub(crate) fn translate(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    boolean_member(this, cx, HTMLElementBooleanMember::Translate)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-translate
pub(crate) fn set_translate(this: &DomNode, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    set_boolean_member(this, cx, HTMLElementBooleanMember::Translate, value)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-dir
pub(crate) fn dir(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    string_member(this, cx, HTMLElementStringMember::Dir)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-dir
pub(crate) fn set_dir(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_string_member(this, cx, HTMLElementStringMember::Dir, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
pub(crate) fn hidden(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<BooleanOrUnrestrictedDoubleOrDOMString>> {
    Ok(Some(match dom_bindings::html_element_hidden(cx, this.cell()) {
        Hidden::UntilFound => BooleanOrUnrestrictedDoubleOrDOMString::DOMString(Utf16String::from_utf8("until-found")),
        Hidden::Boolean(hidden) => BooleanOrUnrestrictedDoubleOrDOMString::Boolean(hidden),
    }))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
pub(crate) fn set_hidden(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: Option<BooleanOrUnrestrictedDoubleOrDOMString>,
) -> WebIdlResult<()> {
    let value = match value {
        Some(BooleanOrUnrestrictedDoubleOrDOMString::Boolean(value)) => HiddenValue::Boolean(value),
        Some(BooleanOrUnrestrictedDoubleOrDOMString::UnrestrictedDouble(value)) => HiddenValue::Double(value),
        Some(BooleanOrUnrestrictedDoubleOrDOMString::DOMString(value)) => HiddenValue::String(value),
        None => HiddenValue::Null,
    };
    dom_bindings::set_html_element_hidden(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
pub(crate) fn draggable(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    boolean_member(this, cx, HTMLElementBooleanMember::Draggable)
}

/// https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
pub(crate) fn set_draggable(this: &DomNode, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    set_boolean_member(this, cx, HTMLElementBooleanMember::Draggable, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
pub(crate) fn spellcheck(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    boolean_member(this, cx, HTMLElementBooleanMember::Spellcheck)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
pub(crate) fn set_spellcheck(this: &DomNode, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    set_boolean_member(this, cx, HTMLElementBooleanMember::Spellcheck, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
pub(crate) fn writing_suggestions(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    string_member(this, cx, HTMLElementStringMember::WritingSuggestions)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
pub(crate) fn set_writing_suggestions(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_string_member(this, cx, HTMLElementStringMember::WritingSuggestions, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#attr-autocapitalize
pub(crate) fn autocapitalize(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    string_member(this, cx, HTMLElementStringMember::Autocapitalize)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#attr-autocapitalize
pub(crate) fn set_autocapitalize(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_string_member(this, cx, HTMLElementStringMember::Autocapitalize, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
pub(crate) fn autocorrect(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    boolean_member(this, cx, HTMLElementBooleanMember::Autocorrect)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
pub(crate) fn set_autocorrect(this: &DomNode, cx: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    set_boolean_member(this, cx, HTMLElementBooleanMember::Autocorrect, value)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-contenteditable
pub(crate) fn content_editable(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(Utf16String::from_ascii(
        dom_bindings::html_element_content_editable(cx, this.cell()).as_bytes(),
    ))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-contenteditable
pub(crate) fn set_content_editable(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    dom_bindings::set_html_element_content_editable(cx, this.cell(), value).map_err(|InvalidContentEditableValue| {
        dom_exception(
            "SyntaxError",
            "Invalid contentEditable value, must be 'true', 'false', 'plaintext-only' or 'inherit'",
        )
    })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-iscontenteditable
pub(crate) fn is_content_editable(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::html_element_is_content_editable(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-accesskeylabel
pub(crate) fn access_key_label(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::html_element_access_key_label(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-click
pub(crate) fn click(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::html_element_click(cx, this.cell());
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
pub(crate) fn offset_parent(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live HTML element, the bindings run on the main thread, and the offset parent is a live
    //         element.
    Ok(unsafe {
        libweb_rust::dom::cssom_view::html_element_offset_parent(cx, this.cell())
            .map(|element| DomNode::from_cell(element))
    })
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsettop
pub(crate) fn offset_top(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::OffsetTop)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetleft
pub(crate) fn offset_left(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::OffsetLeft)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetwidth
pub(crate) fn offset_width(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::OffsetWidth)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlelement-offsetheight
pub(crate) fn offset_height(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::OffsetHeight)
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
pub(crate) fn set_inner_text(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // The innerText setter steps are to run set the inner text steps with this and the given value.
    dom_bindings::html_element_set_inner_text(cx, this.cell(), &value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute:dom-outertext-2
pub(crate) fn set_outer_text(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    match dom_bindings::html_element_set_outer_text(cx, this.cell(), &value) {
        Ok(()) => Ok(()),
        Err(OuterTextException::ParentIsNull) => Err(dom_exception(
            "NoModificationAllowedError",
            "setOuterText: parent is null",
        )),
        Err(OuterTextException::Replace(validity)) => check_validity(validity),
    }
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-attachinternals
pub(crate) fn attach_internals(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ElementInternals>> {
    let not_supported_error = |message| Err(dom_exception("NotSupportedError", message));

    // 1. If this's is value is not null, then throw a "NotSupportedError" DOMException.
    if dom_bindings::is_value(cx, this.cell()).is_some() {
        return not_supported_error("ElementInternals cannot be attached to a customized built-in element");
    }

    // 2. Let definition be the result of looking up a custom element definition given this's custom element registry,
    //    this's namespace, this's local name, and null.
    let definition = dom_bindings::look_up_a_custom_element_definition_of_element(cx, this.cell()).as_ptr();

    // 3. If definition is null, then throw an "NotSupportedError" DOMException.
    if definition.is_null() {
        return not_supported_error("ElementInternals cannot be attached to an element that is not a custom element");
    }
    // SAFETY: The custom element registry keeps the definition alive.
    let definition = unsafe { definition_from_abi(definition) };

    // 4. If definition's disable internals is true, then throw a "NotSupportedError" DOMException.
    if definition.disable_internals {
        return not_supported_error("ElementInternals are disabled for this custom element");
    }

    // 5. If this's attached internals is non-null, then throw an "NotSupportedError" DOMException.
    if dom_bindings::attached_internals(cx, this.cell()).is_some() {
        return not_supported_error("ElementInternals already attached");
    }

    // 6. If this's custom element state is not "precustomized" or "custom", then throw a "NotSupportedError"
    //    DOMException.
    if !matches!(
        dom_bindings::custom_element_state(cx, this.cell()),
        CustomElementState::Precustomized | CustomElementState::Custom
    ) {
        return not_supported_error("Custom element is in an invalid state to attach ElementInternals");
    }

    // 7. Set this's attached internals to a new ElementInternals instance whose target element is this.
    let internals = ElementInternals::create(cx.vm(), *this);
    let cell = NonNull::new(cell_into_abi(internals)).expect("a cell is not null");
    dom_bindings::set_attached_internals(cx, this.cell(), cell);

    // 8. Return this's attached internals.
    Ok(internals)
}
