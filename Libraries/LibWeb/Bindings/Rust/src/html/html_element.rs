/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLElement that are implemented in Rust, https://html.spec.whatwg.org/multipage/dom.html#htmlelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, PopoverException};
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::{CallContext, Exception, WebIdlResult};

/// https://html.spec.whatwg.org/multipage/dom.html#showpopoveroptions
pub(crate) struct ShowPopoverOptions {
    pub(crate) source: Option<CppInterface>,
}

/// https://html.spec.whatwg.org/multipage/dom.html#togglepopoveroptions
pub(crate) struct TogglePopoverOptions {
    pub(crate) parent: ShowPopoverOptions,
    pub(crate) force: Option<bool>,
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
pub(crate) fn popover(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::html_element_popover(this.cell()) }.map(Utf16String::from_utf8))
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-popover
pub(crate) fn set_popover(this: &DomNode, _: &mut CallContext, value: Option<Utf16String>) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_html_element_popover(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-showpopover
pub(crate) fn show_popover(this: &DomNode, _: &mut CallContext, options: ShowPopoverOptions) -> WebIdlResult<()> {
    let source = source_node(options.source.as_ref());
    // SAFETY: The nodes are live HTML elements, and the bindings run on the main thread.
    unsafe { dom_bindings::html_element_show_popover(this.cell(), source.as_ref().map(DomNode::cell)) }
        .map_err(popover_exception)
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-hidepopover
pub(crate) fn hide_popover(this: &DomNode, _: &mut CallContext) -> WebIdlResult<()> {
    // SAFETY: The node is a live HTML element, and the bindings run on the main thread.
    unsafe { dom_bindings::html_element_hide_popover(this.cell()) }.map_err(popover_exception)
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-togglepopover
pub(crate) fn toggle_popover(
    this: &DomNode,
    _: &mut CallContext,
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
