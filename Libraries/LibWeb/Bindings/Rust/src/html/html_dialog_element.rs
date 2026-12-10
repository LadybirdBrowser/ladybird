/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLDialogElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/interactive-elements.html#htmldialogelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, DialogException};

use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

fn dialog_exception(exception: DialogException) -> Exception {
    let message = match exception {
        DialogException::AlreadyOpen => "Dialog already open",
        DialogException::DocumentNotFullyActive => "Document is not fully active",
        DialogException::NotConnected => "Dialog not connected",
        DialogException::OpenAsPopover => "Dialog already open as popover",
    };
    dom_exception("InvalidStateError", message)
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-returnvalue
pub(crate) fn return_value(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live dialog element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::dialog_element_return_value(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-returnvalue
pub(crate) fn set_return_value(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live dialog element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_dialog_element_return_value(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-closedby
pub(crate) fn closed_by(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live dialog element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::dialog_element_closed_by(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-closedby
pub(crate) fn set_closed_by(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live dialog element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_dialog_element_closed_by(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-show
pub(crate) fn show(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live dialog element, and the bindings run on the main thread.
    unsafe { dom_bindings::dialog_element_show(this.cell()) }.map_err(dialog_exception)
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-showmodal
pub(crate) fn show_modal(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live dialog element, and the bindings run on the main thread.
    unsafe { dom_bindings::dialog_element_show_modal(this.cell()) }.map_err(dialog_exception)
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-close
pub(crate) fn close(this: &DomNode, _: &BrandedCallContext<'_>, return_value: Option<Utf16String>) -> WebIdlResult<()> {
    // SAFETY: The node is a live dialog element, and the bindings run on the main thread.
    unsafe { dom_bindings::dialog_element_close(this.cell(), return_value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-requestclose
pub(crate) fn request_close(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    return_value: Option<Utf16String>,
) -> WebIdlResult<()> {
    // SAFETY: The node is a live dialog element, and the bindings run on the main thread.
    unsafe { dom_bindings::dialog_element_request_close(this.cell(), return_value) };
    Ok(())
}
